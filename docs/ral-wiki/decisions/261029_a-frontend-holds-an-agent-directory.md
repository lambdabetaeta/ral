---
status: active
amended_by: [decisions/261221_one-log-per-run]
verified_at_commit: 044fc1dd4
verified_at_date: 2026-12-26
anchors: [AgentDirectory, AgentDirectory::act, AgentDirectory::certify, Run, Host::end, ModelSelection, take_front, Window, Hub, tui_loop::run]
---

# A frontend holds an agent directory

**A frontend reaches agents only through the run, never holding one: the TUI and the desktop are windows, headless holds an `AgentDirectory`; a host owns their launch, feed and joined end.**

## Context

exarch's frontends, the TUI, headless and Synod, outlive individual agents. A frontend that held an agent, a launch or a copy of an agent's state could keep resources alive past the fleet's end, or drift from the agent's own record.

## Decision

- **One reach.** Frontends name agents by `AgentId` and act only through the run: through the agent directory or through window actions routed to it by the hub. The reach is pinned by [[invariants/exarch-is-a-dag|exarch-is-a-dag]].
- **The TUI and the desktop are windows** ([[design/window|window]]): a fold of the log's lines and a sender of numbered actions, over a stream. They hold no agent directory and ask the live run nothing. The desktop and the terminal start an exarchate by the same step, and neither has more of it than its stream.
- **Folded, not copied.** The agent owns the provider client. The agent directory projects the run's live state and model selection, never the client; a window reads the selection off the log's lines. Neither has a second source of selection.
- **Frontends never write the log.** Before releasing a durable result, a frontend has its line certified ([[internals/session-record|session record]]).
- **An agent directory never retains a launch.** It holds the run alone, and the run holds nothing of the launch, so retaining an agent directory across the joined end cannot keep a guest's engine factory alive.
- **A frontend observes completion.** The run is over, for a window, when every root born has died; and what they worked in has ended; a later root's birth precedes its creator's death, and helper death precedes root death because teardown joins helpers first.

## Rejected

- **A weak fleet reference in the agent directory.** An upgraded call racing the end would still retain the launch.
- **Hiding the launch-support modules** (`app`, `card`, `config`, `policy`, `prompt`, `provider`, `record`, `account_store`). The apps give their `Product` in terms of these, and draw and choose by them. What constructs a fleet (`host`, `vm`, `config`, a run's lock and its scratch) is hidden.

## Consequences

- `host` is the crate's own, open to tests alone (`test-util`); `agent_directory` has operations, signals and commands.
- A model switch asks the agent to build a client. It records the selection with the command take, certifies the line outside the run lock and then installs the client. A failed build records the refusal and leaves the selection unchanged.
- A switch takes effect at the next request. A helper launched with inheritance takes the current client. On resume, roots take the launch selection; a helper keeps its recorded one or is closed ([[internals/resume|resume]]).
- The run persists a project selection only from a live model change, once certified; birth and reopen do not change it.
- The agent directory can cut a human-root tree without recording a close, or, for a window's `/quit`, end the run. It cannot end a helper independently or subscribe to its feed; it owns no joins.
- `/quit` asks the run to end and gives the terminal back at once; the window waits a few seconds for the run to say that it is over. The usage it prints is what it saw of the log.

## Where

- `exarch/src/{lib,host,agent_directory}.rs`, `exarch/src/bus/run.rs`: `AgentDirectory`, `Run`, `Host::end` and the order of the end.
- `exarch/src/agent/{command,recover}.rs`: `take_front`, `preflight`; `exarch/src/provider/source.rs`: `ProviderSource::reopen`.
- `exarch/src/window.rs`, `exarch/src/window/serve.rs`: `Window`, `Hub`. `exarch/src/tui/{app,tui_loop}.rs`: `App::hear`, `tui_loop::run`.
- `desktop/src/assistant/{starting,attend}.rs`: desktop startup and its window. `lint/tests/arch/exarch_layering.rs`: frontend reach checks.
