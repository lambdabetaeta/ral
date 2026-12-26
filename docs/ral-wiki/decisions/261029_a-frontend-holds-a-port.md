---
status: active
amended_by: [decisions/261221_one-log-per-run]
verified_at_commit: 044fc1dd4
verified_at_date: 2026-12-26
anchors: [Port, Port::act, Port::certify, Run, Host::end, Selected, take_front, Window, Hub, tui_loop::run]
---

# A frontend holds a port

**A frontend reaches agents only through the run, never holding one: the TUI and the desktop are windows, headless holds a port; a host owns their launch, feed and joined end.**

## Context

exarch's frontends, the TUI, headless and Synod, outlive individual agents. A frontend that held an agent, a launch or a copy of an agent's state could keep resources alive past the fleet's end, or drift from the agent's own record.

## Decision

- **One reach.** Frontends name agents by `AgentId` and act only through the run: a port, or a window's acts, which the hub carries out through the port. The reach is pinned by [[invariants/exarch-is-a-dag|exarch-is-a-dag]].
- **The TUI and the desktop are windows** ([[design/window|window]]): a fold of the log's lines and a sender of numbered acts, over a stream. They hold no port and ask the live run nothing. What the desktop does beside that, to folders, machine and gate, it does as the run's host, through `Host`. Headless reads the raw feed instead: it prints each step in its order and the reason of a cancelled root, which a window is not told.
- **Folded, not copied.** The agent owns the provider client. A port projects the run's live state and model selection, never the client; a window reads the selection off the log's lines. Neither has a second source of selection.
- **Frontends never write the log.** Before releasing a durable result, a frontend has its line certified ([[internals/session-record|session record]]).
- **A port never retains a launch.** It holds the run alone, and the run holds nothing of the launch, so retaining a port across the joined end cannot keep a guest's engine factory alive.
- **A frontend observes completion.** The run is over, for a window, when every root born has died; a later root's birth precedes its creator's death, and helper death precedes root death because teardown joins helpers first.

## Rejected

- **A weak fleet reference in the port.** An upgraded call racing the end would still retain the launch.
- **Hiding the launch-support modules** (`app`, `card`, `config`, `policy`, `prompt`, `provider`, `record`, `wallet`). Synod constructs its fleet from them; hiding them would redesign that construction without isolating agents any further.

## Consequences

- `host` exports construction, admission and engine types; `port` exports operations, signals and commands.
- A model switch asks the agent to build a client. It records the selection with the command take, certifies the line outside the run lock and then installs the client. A failed build records the refusal and leaves the selection unchanged.
- A switch takes effect at the next request. A helper launched with inheritance takes the current client. On resume, roots take the launch selection; a helper keeps its recorded one or is closed ([[internals/resume|resume]]).
- The run persists a project selection only from a live model change, once certified; birth and reopen do not change it.
- A port can cut a human-root tree without recording a close, or, for a window's `/quit`, end the run. It cannot end a helper independently or subscribe to its feed; it owns no joins.
- `/quit` asks the run to end and gives the terminal back at once; the window waits a few seconds for the run to say that it is over. The CLI then joins the host before printing final usage.

## Where

- `exarch/src/{lib,host,port}.rs`, `exarch/src/bus/run.rs`: `Port`, `Run`, `Host::end` and the joined-end reporting order.
- `exarch/src/agent/{command,recover}.rs`: `take_front`, `preflight`; `exarch/src/provider/bureau.rs`: `Bureau::reopen`.
- `exarch/src/window.rs`, `exarch/src/window/serve.rs`: `Window`, `Hub`. `exarch/src/tui/{app,tui_loop}.rs`: `App::hear`, `tui_loop::{run, report}`.
- `desktop/src/assistant/conversation.rs`, `desktop/src/assistant/attend/`: the desktop's window and its host. `lint/tests/arch/exarch_layering.rs`: frontend reach checks.
