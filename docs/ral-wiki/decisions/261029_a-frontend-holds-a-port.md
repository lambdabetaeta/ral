---
status: active
verified_at_commit: 07be3f387b128199af67a1b641710c0d55cc54fa
verified_at_date: 2026-12-19
anchors: [Port, AgentRow, Registry, Host, Selected, take_command, Tabs::settled, Leaving]
---

# A frontend holds a port

**A frontend addresses agents only through a port; a host owns their launch, feed and joined end.**

## Context

exarch has two frontends, the TUI and Synod, and both outlive individual agents. A frontend that held an agent, a launch or a copy of an agent's state could keep resources alive past the fleet's end, or drift from the agent's own record.

## Decision

- **One reach.** Frontends name agents by `AgentId` and act only through `Port`. The reach is pinned by [[invariants/exarch-is-a-dag|exarch-is-a-dag]].
- **Folded, not copied.** An agent owns its immutable client in `Body.client`. The port reads the cell's status, including the mail's debt and `Model::selected()`, exposed as `AgentRow.selected`, never the client. Model, account and tuning come from that fold, so a frontend has no second copy to drift.
- **Frontends never write a log.** `Born.reader` permits catch-up, not append. `Emitter` and `AgentLog` are crate-private; the agent records its own model switches.
- **A port never retains a launch.** It holds `Arc<Registry>` and a usage meter, not `Fleet` or `Launch`, so a port kept across `Host::end` cannot keep Synod's engine factory alive.
- **A frontend's end is observed.** After a drain to empty the TUI finishes once no root tab is still attended, that is, every root has received `Died`. Initial births precede `tui::run`; a later root's birth precedes its creator's death; a helper's death precedes its root's, because teardown joins helpers first. So no producer can remain unseen after that drain.

## Rejected

- **A weak fleet reference in the port.** An upgraded call racing the end would still retain the launch.
- **Hiding the launch-support modules** (`app`, `card`, `config`, `policy`, `prompt`, `provider`, `record`, `wallet`). Synod constructs its fleet from them; hiding them would redesign that construction without isolating agents any further.

## Consequences

- `host` exports construction, admission and engine types; `port` exports operations, signals and commands.
- `Command::Model(Pick)` asks the owner to build a client. Success records `Control::ModelChanged` with the bureau's `Selected` stamp on the take-up line, syncs outside the cell, then replaces the client. A failed build takes the command with its error and leaves the selection unchanged; a failed recording ends the life and prevents the switch.
- A switch takes effect at the next request: an in-flight request keeps its client. Helpers launched with `inherit` take the current client. Resume builds the launch's client and does not restore a recorded switch.
- The TUI persists a selection only from a live `ModelChanged` once `Signal::Synced` covers it; replay, catch-up, birth and reopen change no project selection.
- `Port::end(agent)` ends that agent and its descendants, which their owners still join. No port operation ends the fleet, and the port offers no feed subscription: the host owns the single feed and the fleet-wide end.
- `/quit` leaves the TUI without ending agents: `tui::run` returns `Leaving` after restoring the terminal, and `lib::run` then calls `Host::end` and prints the final usage.

## Where

- `exarch/src/{lib,host,port}.rs`, `exarch/src/agent/fleet.rs`: public boundary, registry ownership, feed, joins and report ordering.
- `exarch/src/agent/{command,attend,deliberate}.rs`, `exarch/src/bus/mailbox.rs`, `exarch/src/provider/bureau.rs`: normalised selection and recorded switching.
- `exarch/src/record/{seam,session}.rs`, `exarch/src/tui/{app,tabs,tui_loop}.rs`: read-only catch-up, record-driven persistence and observed completion.
- `exarch/src/vm.rs` (`Guest::root`), `desktop/src/assistant/runtime.rs`, `desktop/src/window/{state,conversation}.rs`: root ids, per-agent end and launch-independent inlets.
- `lint/tests/arch/exarch_layering.rs`: the DAG and frontend reach checks.

## See also

[[decisions/261029_an-agent-is-a-thread|an-agent-is-a-thread]], [[map/exarch/frontend|frontend]], [[map/synod|synod]].
