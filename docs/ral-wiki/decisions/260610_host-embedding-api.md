---
status: active
verified_at_commit: e05b402a
verified_at_date: 2026-12-14
anchors: [BakedPrelude, bake_prelude, boot_runtime, boot_shell, HostSurface, baked_prelude]
---

# Hosting a shell is a baked prelude plus one boot call

**Embedding ral-core is a baked prelude plus one boot call; everything a host does differently happens around that call.**

## Context

Every host (the REPL, exarch, the test harnesses) must decode a build-time prelude blob, construct a shell, seed its environment and register the prelude and its type hints. Copies of that sequence must agree on a schema-less blob, so an IR shape change silently corrupts the decode in whichever copy is missed.

## Decision

- **The prelude is baked by the host's build script.** `bake_prelude` parses, elaborates and checks `prelude.ral` against core's manifest and returns a blob; the host's `build.rs` writes it to `OUT_DIR` and `baked_prelude!` embeds it as a `static BakedPrelude`. It is a macro because `include_bytes!` must expand against the host's own `OUT_DIR`. `ral-core` is a build-dependency of each host, so a change to the IR's shape recompiles and reruns the script.
- **Every prelude phrase is a `Define` of a literal or a thunk.** A computed binding could close over facts of the baking process and differ between processes, and a child on a socket re-derives the prelude tier by name from its own bake instead of receiving it by value.
- **`BakedPrelude::seat` installs it whole.** The prelude runs once per bake on a core-only shell; the resulting map, frozen, is the Σ prelude tier every shell seated from that bake starts from.
- **One boot call.** `boot_runtime(terminal, &PRELUDE, &surface)` installs the host's `HostSurface` and then seats the prelude, so the checker and the runtime agree on the builtins by construction. `boot_shell` is that plus a root shell at a cwd with the host's environment seeded. Hosts call `boot_runtime` from their engine installer.
- **No builder, no config bag.** The divergent steps (terminal handling, rc sourcing, grant layers, output capture, watchdogs) stay in the hosts, interposed around the call. A per-run entry is not part of embedding: evaluation goes through the engine protocol and `Shell::run` ([[decisions/260618_run-turn-is-host-api|run-turn-is-host-api]]).

## Rejected

- A builder or configuration struct for the boot call: the only variation is the surface and the terminal, and both are arguments.

## Where

- `core/src/shell/boot.rs`: `BakedPrelude`, `BakedPrelude::seat`, `bake_prelude`, `baked_prelude!`, `HostSurface`, `boot_runtime`, `boot_shell`.
- `ral/build.rs`, `exarch/build.rs`: the build-script half. `ral/src/engine.rs`, `exarch/src/boot.rs`: the callers of `boot_runtime`.
- See [[design/exarch-architecture|exarch-architecture]] and [[internals/compilation-ladder|compilation-ladder]].
