# Exarch's modules form a DAG

**Exarch's top-level modules form a directed acyclic graph, and the layered pairs fix which side of each boundary a module sits on.**

## Why

- `failure` is a leaf module: it holds exarch's own `HostCause` failures and `record.jsonl` persistence error families, importing no other `crate::*` module ([[invariants/core-names-no-host|core-names-no-host]]).
- `provider` below `record`: a provider handles requests and knows nothing of the durable log. `record` below `exarchate`: the log is a plain value that holds no lock or handle, and `exarchate` writes it and publishes.
- `board` above `record` and below `exarchate`: it holds what was said and knows of no agent that lives; `exarchate` writes the line that names a post. `window` reads it for the person.
- `mcp` above `provider`, whose transport and secrets it borrows, and below `agent`: a client that knows of no agent, grant or vault.
- `schedule` below `record`: it holds the terms of a wakeup, and the log holds the bookings. `exarchate` below `agent`: it owns the lock and the mailbox, so `shell_eval` reaches an agent without depending on it.
- `agent` below `agent_directory`, `host`, `tui` and `headless`; `agent_directory` below `host`, `headless`, `window` and `vm`: the host launches and joins roots, and the agent directory addresses them without retaining their launch.
- `window` above `agent_directory`, `record` and `provider`, below `tui`: what a window knows is a fold of the log's lines, which asks the live exarchate for nothing but its accounts.
- Frontends reach agents only through the exarchate: `tui`, through `window`, names none of `agent`, `exarchate`, `host` or `agent_directory`; `headless`, through `agent_directory`, names none of `agent`, `exarchate` or `host`; and `vm`, `product` and `folders` name neither `agent` nor `exarchate`. Only `launch`, `product` and `folders` depend on `vm`, and lie above it: a product says which folders may be shared, and what an exarchate shares is over its machine.

## Where

`lint/tests/arch/exarch_layering.rs`, over every production `crate::` reference between top-level modules (`main` counts as `lib`; test scaffolding is skipped): `exarch_modules_form_a_dag` rejects a cycle and every violated `LAYERED` pair; `frontends_reach_agents_through_the_agent_directory` pins the frontend reach and the `vm` rule. The full layering is on [[map/exarch|exarch]].

## See also

[[invariants/a-line-is-a-checked-decision-or-local-batch|a-line-is-a-checked-decision-or-local-batch]], [[design/exarch-architecture|exarch-architecture]].
