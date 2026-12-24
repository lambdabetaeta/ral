---
status: active
verified_at_commit: e05b402a
verified_at_date: 2026-12-14
anchors: [extend_session, stage_session, evaluate_closed, run_module, load_module, MAX_SOURCE_DEPTH, UseRefusal]
---

# `use` carries no cache

**`use` carries no cache: a module is re-read and linked at every check, so what a program runs is what its sources say now.**

## Context

A module cache keyed by canonical path has no invalidation hook, so all it changes is when a file's bindings are observed, and in a shell that buys nothing:

- In a long-lived REPL a cached module serves its old bindings after an edit, and its effects run only on first load; the remedy is a restart, which discards the cache.
- Scripts are separate processes with separate caches, so a cache deduplicates only within one process.
- Within one process the saving is rare and cheap to forgo: the REPL is human-paced, an in-run diamond of imports is uncommon, and a caller who minds binds the record once with `let`.

## Decision

- **Every check reads and links the module again; every evaluation runs the linked body again.** There is no cache and no run-time file read. A thunk already checked keeps the IR it linked.
- **A module is a closed unit linked statically:** one written path, linked when the importer is checked, checked and run under Σ alone, its refusals compile errors no `try` catches ([[design/modules|modules]], [[invariants/a-module-is-a-closed-unit|a-module-is-a-closed-unit]]).
- **Hosts reach the same check through three entry points:** a closed unit that yields a value (profiles, exarch's config and net policy, the REPL theme); a session extension whose `let`s join the session (exarch's agent library); and a staged extension whose `let`s join only when the host accepts the result (the rc; `plugins.ral`, whose `let`s are never published).

## Rejected

- **A module cache** keyed by canonical path: it buys nothing in a shell and serves stale bindings in a REPL.
- **A search path (`RAL_PATH`) or name-based module lookup:** which file a program loads would depend on the host's environment. The written path is the sole candidate.
- **A plugin loader or plugin directory:** a plugin is a module `plugins.ral` links by `use`.

## Where

- `core/src/shell/load.rs`: `load_module` resolves, reads, checks and links; `MAX_SOURCE_DEPTH` is 23, what one machine per `use` can run; the entry points are `evaluate_closed`, `extend_session` and `stage_session`, and `run_module` runs a linked module and projects its public names.
- `core/src/compile.rs`: `UseRefusal` (`Read`, `Compile`, `Cycle`, `Depth`, and `Unavailable` where a compilation context has no loader).
- `ral/src/engine/rc/source.rs` applies the rc through `stage_session`; `exarch/src/library.rs` loads the agent library through `extend_session`.
- Pinned in `core/tests/integration/api/modules.rs`; SPEC §10.3 and §10.4.
