---
generated_at_commit: 41a1ca7e
generated_at_date: 2026-12-13
covers_paths: [ral/src/site.rs]
---

# Map: repl (the ral binary)

**`ral/` is the `ral` binary: argv dispatch into an engine it boots in process and speaks to only through the [[design/engine-protocol|engine protocol]], driving one of two frontends.** Language, evaluator and capability machinery live in [[map/core|ral-core]]; neither the REPL nor batch holds a `Shell`.

- Batch and the REPL each boot an `IdentityTransport` from their own installer and dispatch the `_ral-boot` builtin as their first run. Every evaluation after it is a dispatch and every read of engine state a typed probe ([[map/repl/startup|startup]]).
- The REPL presents one `Surface`, `Minimal` (canonical stdin) or `Readline` (the default editor), chosen by `--surface`, else the rc `surface:` key; `RAL_INTERACTIVE_MODE=minimal` forces `Minimal` ([[map/repl/frontend|frontend]]).
- Editor state is host-side, in `ReplHost` and `PluginRuntime`. The `_ed-*` builtins are engine-side and ask the host for it through the `` `repl-editor `` enquiry; core holds no editor state ([[design/builtins|builtins]]).
- `site.rs` declares the crate's typed exemption sites for banned calls ([[invariants/a-banned-call-is-exempt-only-at-a-typed-site|typed sites]]).

## Subsystems

- [[map/repl/startup|startup]] — pre-main roles, the POSIX bridge, argv to `Mode`, the engine installers, batch execution, platform glue.
- [[map/repl/loop|loop]] — `Session`, the one-dispatch cycle, `ReplHost`, prompt, rc application, theme.
- [[map/repl/frontend|frontend]] — the `Frontend` seam, minimal and rustyline editors, completion, the external-editor hook.
- [[map/repl/plugins|plugins]] — the plugin runtime, `_ed-*` builtins, installer and key router.

## See also

[[map/core|core]] is the engine this binary drives; [[map/exarch|exarch]] embeds the same engine under an agent instead of a human at the prompt. The formal account is `docs/SPEC.md` §15–§16.
