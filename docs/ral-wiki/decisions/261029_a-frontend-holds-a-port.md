---
status: active
amended_by: [decisions/261221_one-log-per-run]
verified_at_commit: 1a800c9be
verified_at_date: 2026-12-22
anchors: [Port, Port::end, Port::certify, AgentRow, Registry, Host::end, Selected, take_command, Tabs::settled, tui_loop::run, tui_loop::report]
---

# A frontend holds a port

**A frontend addresses agents only through a port; a host owns their launch, feed and joined end.**

## Context

exarch has two frontends, the TUI and Synod, and both outlive individual agents. A frontend that held an agent, a launch or a copy of an agent's state could keep resources alive past the fleet's end, or drift from the agent's own record.

## Decision

- **One reach.** Frontends name agents by `AgentId` and act only through `Port`. The reach is pinned by [[invariants/exarch-is-a-dag|exarch-is-a-dag]].
- **Folded, not copied.** The agent owns the provider client. The port projects the run's live state and model selection, never the client. Model, account and tuning come from the fold, so a frontend has no second source of selection.
- **Frontends never write the log.** A birth supplies a read-only projection for catch-up, not a writer. Before releasing a durable result, a frontend asks the port to certify its line ([[internals/session-record|session record]]).
- **A port never retains a launch.** It holds the registry and usage meter, not the fleet or launch, so retaining it across the joined end cannot keep Synod's engine factory alive.
- **A frontend observes completion.** The TUI drains the feed before checking that all root tabs have received death notifications. A later root's birth precedes its creator's death; helper death precedes root death because teardown joins helpers first.

## Rejected

- **A weak fleet reference in the port.** An upgraded call racing the end would still retain the launch.
- **Hiding the launch-support modules** (`app`, `card`, `config`, `policy`, `prompt`, `provider`, `record`, `wallet`). Synod constructs its fleet from them; hiding them would redesign that construction without isolating agents any further.

## Consequences

- `host` exports construction, admission and engine types; `port` exports operations, signals and commands.
- A model switch asks the agent to build a client. It records the selection with the command take, certifies the line outside the run lock and then installs the client. A failed build records the refusal and leaves the selection unchanged.
- A switch takes effect at the next request. A helper launched with inheritance takes the current client. On resume, roots take the launch selection; a helper keeps its recorded one or is closed ([[internals/resume|resume]]).
- The TUI persists a project selection only from a live model change, once certified; catch-up, birth and reopen do not change it.
- A port can cut a human-root tree without recording a close. It cannot end a helper independently, end the run or subscribe to its feed; it owns no joins.
- `/quit` returns after restoring the terminal. The CLI then ends and joins the host before printing final usage.

## Where

- `exarch/src/{lib,host,port}.rs`, `exarch/src/agent/fleet.rs`: `Port`, `AgentRow`, `Port::end`, `Registry`, `Host::end` and the joined-end reporting order.
- `exarch/src/agent/{command,recover}.rs`: `take_command`, `preflight`; `exarch/src/provider/bureau.rs`: `Bureau::reopen`; `exarch/src/bus/seam.rs`: `Reader`.
- `exarch/src/tui/{app,tabs,tui_loop}.rs`: selection persistence, `Tabs::settled`, `tui_loop::{run, report}`.
- `desktop/src/assistant/runtime.rs`, `desktop/src/window/{state,conversation}.rs`: root IDs, root cuts and launch-independent inlets. `lint/tests/arch/exarch_layering.rs`: frontend reach checks.
