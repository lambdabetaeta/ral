# The ral binary's modules form a DAG, and only its engine half holds a Shell

**The `ral` binary is three layers, `protocol` below `engine` below the front-ends, and only the engine half holds a `Shell`.**

## Why

- `protocol` below `engine` and `cli`: what the halves say to each other (the boot request and answer, the rc's settings, the enquiry classes, a plugin's manifest, key notation, and `protocol::failure`'s `HostCause` errors) names neither half, so both can be changed without the other ([[invariants/core-names-no-host|core-names-no-host]]).
- `engine` below `startup`, `batch` and `repl`: everything that runs on a `Shell` (the engine definitions, the boot native, rc sourcing, the plugin installer, the `_ed-*` builtins, the external editor) reaches no front-end. A front-end therefore holds only a transport, and what it can ask of the engine is what the [[design/engine-protocol|engine protocol]] carries.
- Only `engine` holds a `Shell`: outside `engine.rs` and `engine/`, production code names no `Shell`, `Mooring` or `Value`, so a front-end cannot grow an engine capability the protocol lacks.
- `cli` and `surface` below `batch` and `repl`: argv parsing and the printing of surfaced values are shared without either front-end reaching the other, and `batch` and `repl` never reach each other.

## Where

`lint/tests/arch/ral_layering.rs`, over every production `crate::` reference between top-level modules (`main` counts as `lib`; `testkit` is skipped): `ral_modules_form_a_layered_dag` rejects a cycle and every violated `LAYERED` pair; `the_halves_meet_only_in_protocol` pins that `protocol` names no ral module, that `engine` reaches none of `repl`, `batch`, `cli` and `startup`, and that `batch` and `repl` never reach each other; `only_the_engine_names_a_shell` pins the ban on the whole words `Shell`, `Mooring` and `Value` outside `engine.rs`, `engine/` and `testkit.rs`, so a module-qualified or renamed path is caught too; nothing else in `ral` is called `Shell`. The layers are on [[map/repl|repl]].

## See also

[[invariants/exarch-is-a-dag|exarch-is-a-dag]], [[design/engine-protocol|engine-protocol]], [[invariants/ral-is-one-executable|ral-is-one-executable]].
