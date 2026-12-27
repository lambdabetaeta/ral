---
generated_at_commit: 6c9cd2106937b7b4ad62801b165bd1dc46b52815
generated_at_date: 2026-12-23
covers_paths: [ral/src/site.rs, ral/src/protocol.rs, ral/src/protocol/failure.rs, ral/src/command_at.rs, ral/src/testkit.rs]
---

# Map: repl (the ral binary)

**`ral/` is the `ral` binary: argv dispatch into an engine it boots in process and speaks to only through the [[design/engine-protocol|engine protocol]], driving one of two front-ends.** Language, evaluator and capability machinery live in [[map/core|ral-core]]; only the binary's engine half holds a `Shell` ([[invariants/ral-is-a-dag|ral-is-a-dag]]).

## Layers

- `protocol` (`protocol.rs`, `protocol/`) — what the two halves say to each other over core's protocol: the definition tags and the boot request and answer, the rc's settings, the REPL's enquiry classes, the plugins' hooks with their key notation, and `protocol/failure.rs` (`RalFailure` and its plain-Rust sub-enums implementing `ral_core::fact::HostCause` with `HOST = "ral"`, [[invariants/core-names-no-host|core-names-no-host]]). It names neither half. `protocol.rs` also spells the four session hooks both halves use: `BOOT_HOOK`, `PROMPT_HOOK`, `STARTUP_HOOK`, `EDITOR_HOOK`.
- `engine` (`engine.rs`, `engine/`) — everything that runs on a `Shell`: the engine definitions, the boot native, rc sourcing, the plugin installer, the `_ed-*` builtins and the external editor. The front-ends reach it only through `ENGINE_DEFINITIONS` and the protocol.
- the front-ends, `batch.rs` and `repl/` — each holds a transport, and they never reach each other.

## Shape

- Batch and the REPL each boot an `IdentityTransport` from their own definition and dispatch the `boot` session hook as their first run. The hook's value is a native in no one's Σ, so no program can name it. Every evaluation after it is a dispatch and every read of engine state a typed probe ([[map/repl/startup|startup]]).
- The REPL presents one `Surface`, `Minimal` (canonical stdin) or `Readline` (the default editor), chosen by `--surface`, else the rc `surface:` key; `RAL_INTERACTIVE_MODE=minimal` forces `Minimal` ([[map/repl/frontend|frontend]]).
- The line under edit is host-side and is passed to a plugin's handler, whose result says what to draw or do. `ReplHost` holds the plugins' hooks and state cells (`Plugins`, [[map/repl/loop|loop]]). The `_ed-*` builtins are engine-side and ask the host through enquiries where they need it ([[map/repl/plugins|plugins]]); core holds no editor state ([[design/builtins|builtins]]).
- `command_at.rs` — `command_at`, the simple command around the cursor as the lexer reads it, for `_ed-parse` in the engine and `complete` hooks in the REPL.
- `site.rs` declares the crate's typed exemption sites for banned calls ([[invariants/a-banned-call-is-exempt-only-at-a-typed-site|typed sites]]).
- `testkit.rs` (test-only) holds shared engine and rc fixtures: `engine_at`, `dispatch_native_hook`, `booted`, `dressed`.

## Subsystems

- [[map/repl/startup|startup]] — pre-main roles, the POSIX bridge, argv to `Mode`, the engine definitions, the boot request, batch execution, platform glue.
- [[map/repl/loop|loop]] — `Session`, the one-dispatch cycle, `ReplHost`, prompt, the rc and its settings, theme, enquiries.
- [[map/repl/frontend|frontend]] — the `Frontend` trait, minimal and rustyline editors, completion, the external-editor hook.
- [[map/repl/plugins|plugins]] — `_ed-*` builtins, installer and hook table.

## See also

[[map/core|core]] is the engine this binary drives; [[map/exarch|exarch]] embeds the same engine under an agent instead of a human at the prompt. The formal account is `docs/SPEC.md` §21–§25.
