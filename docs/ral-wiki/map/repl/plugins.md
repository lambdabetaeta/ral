---
generated_at_commit: 5068104a
generated_at_date: 2026-12-14
covers_paths: [plugins/, ral/src/repl/plugin.rs, ral/src/repl/plugin/, ral/src/repl/keybinding.rs]
---

# Map: repl / plugins

**A plugin is a module exporting `plugin`, a function from its options to its manifest; its hooks and handlers live engine-side, its editor state and key router host-side in `PluginRuntime`, and the two meet only through dispatches one way and enquiries the other.** The rc links the module by `use`, applies `plugin`, and lists the manifest in `plugins:`. The manifest type is `docs/SPEC.md` §15.5, the events and key notation §15.6, the editor interface §15.7, and the author's guide `docs/PLUGINS.md`.

- `plugin.rs` — `PluginRuntime`, the `Arc<Mutex<…>>` the `ReplHost` holds, split into `EditorHooks`, `Keybindings` and `DeferredDiagnostics`. `run_buffer_change_hooks` and `run_complete_hooks` dispatch through `run_braked`, which runs each under a wall and folds the outcome into `HookHealth`, the circuit breaker (`FAULT_LIMIT`, `BUFFER_CHANGE`, `COMPLETE`). `note` and `admit` take what the installer tells the host. `defer_plugin_message` and `flush_pending_messages` hold plugin diagnostics past a line erase. The lock is never held across a dispatch.
- `plugin/manifest.rs` — `Manifest` (the first-order part the host is told), `KeySpec` (whose `bind` refuses a `reserved_action` key), `LoadedPlugin`, and `parse`, which splits a manifest value into that and the closures the engine keeps; the rc's type guarantees every shape, so `parse` checks only domains.
- `plugin/install.rs` — `vet` judges every manifest reading the shell only; `commit` tells the host of each plugin, then commits its hooks, handlers and ledger entry. `hook_policy` fixes each event's policy. Vetting precedes the rc's first commit ([[invariants/the-rc-commits-nothing-until-judged-whole|the-rc-commits-nothing-until-judged-whole]]), and only a keybinding handler gets a leased terminal ([[invariants/only-a-keybinding-holds-the-terminal|only-a-keybinding-holds-the-terminal]]). Plugins live for the session; a new one needs a new session.
- `plugin/router.rs` — the frontend-neutral key vocabulary: `parse_key_notation` to `KeyChord`s, `KeyRouter` (every binding in load order), `Resolution` (`Claimed`, or `Default` for the editor's built-in tail), `dead_entries`, which pairs a binding with the unguarded entry that shadows it, and `FRONTEND_KEYS`, the one table of the frontend's own keys that the manifest refuses (with Ctrl-C and Ctrl-D) through `reserved_action`.
- `plugin/rustyline.rs` — the rustyline boundary: `sync_plugins` rebinds every distinct sequence to a `RouterKeyHandler` that consults the live router; `key_seq`, the one chord-to-event conversion, through which the frontend also binds `FRONTEND_KEYS`; `CtrlDHandler`.
- `keybinding.rs` — `dispatch_keybinding` dispatches a claimed binding's handler outside the readline borrow with a fresh context; `PendingKeybinding` names the plugin and the binding's index within it.
- `plugin/editor.rs` — host-side editor types: `PluginContext`, installed by `ReplHost` around one hook's dispatch, `EditorState`, and `PluginContext::apply` for one `EditorOp`. All offsets are character offsets.
- `plugin/ed_builtins.rs` — `ED_BUILTINS`, the `_ed-*` builtins. Each checks its grant (`Gated::flag`) before its first effect and puts the rest to the host as one enquiry; an editor op outside a plugin handler is refused. They are part of the REPL surface ([[map/repl/startup|startup]]).
- `plugins/` (repo root) — shipped plugin modules (`autosuggestion`, `fzf-*`, `zoxide`) and `lib/fzf.ral`.

## Hook events

The six events (`HookEvent`, declared once by `hook_events!` in core's `shell/runtime/state/hooks.rs`) are fired from three places: `exec.rs::fire` and `pre_exec` for `pre-exec`, `post-exec` and `chpwd`; `prompt.rs::render` for `prompt`; the rustyline `Hinter` and `Completer` for `buffer-change` and `complete`. Each event's payload and result type is the type the rc is checked against. Every hook run is a `Program::Hook` dispatch through `ReplHost::run_hook`; a fault comes back labelled `plugin 'p' hook 'h'`.

## Tests

`ral/src/repl.rs::engine_at` boots a test engine whose root `dressed_root` fits out; `ral/tests/integration/cli/plugins.rs` drives plugins through a real rc.

## See also

[[map/repl/loop|loop]], [[map/repl/frontend|frontend]], [[design/builtins|builtins]], [[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]].
