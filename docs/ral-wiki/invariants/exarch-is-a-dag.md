# Exarch's modules form a DAG

**Exarch's top-level modules form a directed acyclic graph, and the layered pairs fix which side of each boundary a module sits on.**

## Why

- `failure` is a leaf module: it holds exarch's own `HostCause` failures and `record.jsonl` persistence error families, importing no other `crate::*` module ([[invariants/core-names-no-host|core-names-no-host]]).
- `provider` below `record`: a provider speaks the wire and knows nothing of the durable log. `record` below `bus`: it publishes through its `Publish` trait, never to a concrete bus.
- `bus` below `agent` and `schedule`: the bus owns the mailbox, so `schedule` and `shell_eval` reach an agent without depending on it.
- `agent` below `port`, `host`, `tui` and `headless`; `port` below `host`, `tui`, `headless` and `vm`: the host launches and joins roots, and the port addresses them without retaining their launch.
- Frontends reach agents only through `port`: `tui` and `headless` name none of `agent`, `bus` or `host`, and `vm` names neither `agent` nor `bus` ([[decisions/261029_a-frontend-holds-a-port|a-frontend-holds-a-port]]). Only `lib` depends on `vm`.

## Where

`lint/tests/arch/exarch_layering.rs`, over every production `crate::` reference between top-level modules (`main` counts as `lib`; test scaffolding is skipped): `exarch_modules_form_a_dag` rejects a cycle and every violated `LAYERED` pair; `frontends_reach_agents_through_the_port` pins the frontend reach and the `vm` rule. The full layering is on [[map/exarch|exarch]].

## See also

[[invariants/control-commits-belong-to-record-and-bus|control-commits-belong-to-record-and-bus]], [[design/exarch-architecture|exarch-architecture]].
