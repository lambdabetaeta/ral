---
generated_at_commit: 4069a948e
generated_at_date: 2026-12-23
covers_paths: [plugins/, ral/src/repl/plugin.rs, ral/src/repl/plugin/, ral/src/repl/keybinding.rs, ral/src/protocol/keys.rs, ral/src/protocol/manifest.rs, ral/src/engine/install.rs, ral/src/engine/ed_builtins.rs]
---

# Map: repl / plugins

**A plugin is a module exporting `plugin`, a function from its options to its manifest; its hooks and handlers live engine-side, its editor state and key router host-side in `PluginRuntime`, and the two meet only through dispatches one way and enquiries the other.** The rc links the module by `use`, applies `plugin`, and lists the manifest in `plugins:`. The manifest type is `docs/SPEC.md` §15.5, the events and key notation §15.6, the editor interface §15.7, and the author's guide `docs/PLUGINS.md`.

- `protocol/manifest.rs` — `Manifest` (the first-order part the host is told: name, hook events, `KeySpec`s), `KeySpec` (whose `bind` refuses a `reserved_action` key and yields a `KeyBinding` with compiled chords and guard), and `refusal` and `keybinding_refusal`, the one spelling of a plugin refusal both ends use.
- `protocol/keys.rs` — the frontend-neutral key vocabulary: `parse_key_notation` to `KeyChord`s; `FRONTEND_KEYS`, the one table of the frontend's own keys, each with the `FrontendKeyAction` it binds; `reserved_action`, through which the manifest refuses those keys and Ctrl-C and Ctrl-D, naming `protocol::failure::ReservedKeyAction`; and `builtin_action`, the editor's built-in at a chord.
- `engine/install.rs` — `parse` splits a manifest value into its `Manifest` and the closures the engine keeps (the rc's type guarantees every shape, so it checks only domains); `vet` judges every manifest reading the shell only (checking duplicate names across the rc manifest list); `commit` tells the host of each plugin with `` `repl-plugin <manifest> ``, then commits its hooks and handlers. `hook_policy` fixes each event's policy. Vetting precedes the rc's first commit ([[invariants/the-rc-commits-nothing-until-judged-whole|the-rc-commits-nothing-until-judged-whole]]), and only a keybinding handler gets a leased terminal ([[invariants/only-a-keybinding-holds-the-terminal|only-a-keybinding-holds-the-terminal]]). Plugins live for the session; a new one needs a new session.
- `engine/ed_builtins.rs` — `ED_BUILTINS`, the `_ed-*` builtins. Each checks its grant (`Gated::flag`) before its first effect and puts the rest to the host as one enquiry; an editor op outside a plugin handler is refused. `_ed-parse` asks the host (`EditorOp::Parse`) and `_ed-state` checks for an `FOValue` before sending `EditorOp::StateSet` and attaches a hint to a non-data refusal ([[invariants/core-names-no-host|core-names-no-host]]). They are part of the REPL surface ([[map/repl/startup|startup]]).
- `plugin.rs` — `PluginRuntime`, the `Arc<Mutex<…>>` the `ReplHost` holds: the plugin list (`LoadedPlugin`), the `KeyRouter`, and `EditorHooks`, `Keybindings` and `DeferredDiagnostics`. `admit` takes the manifest the installer tells the host: it binds the keybindings, appends them to the router and runs the shadow lint. `run_buffer_change_hooks` and `run_complete_hooks` dispatch through `run_braked`, which runs each under a wall and folds the outcome into `HookHealth`, the circuit breaker (`FAULT_LIMIT`, `BUFFER_CHANGE`, `COMPLETE`). `defer_plugin_message` and `flush_pending_messages` hold plugin diagnostics past a line erase; `format_plugin_disabled` and `format_plugin_warning` spell them. The lock is never held across a dispatch.
- `plugin/router.rs` — `KeyRouter` owns every binding as a `RouterEntry` (plugin, binding index, `KeyBinding`) in load order and only grows: `admit` appends, `resolve` answers the first allowing entry as `Option<&RouterEntry>`, where `None` is the editor's built-in action, and `bound_keys` lists the distinct sequences. `dead_entries` pairs a binding with the unguarded entry that shadows it.
- `keybinding.rs` — `dispatch_keybinding` dispatches a claimed binding's handler outside the readline borrow with a fresh context; `PendingKeybinding` names the plugin, the binding's index within it and its notation. The rustyline side, `frontend/rustyline/keys.rs`, is on [[map/repl/frontend|frontend]].
- `plugin/editor.rs` — host-side editor types: `PluginContext` for one hook dispatch ([[map/repl/loop|loop]]), `EditorState`, and `PluginContext::apply` for one `EditorOp`. `apply` answers `parse` with `completion::parse_at` and `history` with `History::matching`, and refuses a highlight span of an unknown style, so a `HighlightSpan` carries its resolved escape. All offsets are character offsets.
- `plugins/` (repo root) — shipped plugin modules (`autosuggestion`, `fzf-*`, `zoxide`), `lib/fzf.ral`, and `shipped.ral`, a plain module exporting each one's `plugin` under the plugin's name, so an rc takes one `use` and an element `!{$_shipped[zoxide] [:, key: alt-z]}` each. The engine knows nothing of it. A plugin elsewhere is bound by `let [plugin: _p] = use …` and listed as `!{_p [:]}`.

## Hook events

The six events (`HookEvent`, declared once by `hook_events!` in core's `fact/hook.rs`) are fired from three places: `exec.rs::fire` and `pre_exec` for `pre-exec`, `post-exec` and `chpwd`; `prompt.rs::render` for `prompt`; the rustyline `Hinter` and `Completer` for `buffer-change` and `complete`. The rc is checked against each event's payload and result types ([SPEC §15.6](../../SPEC.md#156-hook-and-keybinding-events)); `complete` shares `CommandAt` with `_ed-parse`. Every hook run is a `Program::Hook` dispatch through `ReplHost::run_hook`; a fault comes back labelled `plugin 'p' hook 'h'`.

## Tests

`booted` in `ral/src/testkit.rs` ([[map/repl|repl]]) sources an rc through a native hook with a `ReplHost`, and `dressed` builds that rc from hook handlers. `ral/tests/integration/cli/plugins.rs` drives plugins through a real rc and applies `docs/rc.example`; `install.rs`'s own tests hold `shipped.ral` to the files beside it.

## See also

[[map/repl/loop|loop]], [[map/repl/frontend|frontend]], [[design/builtins|builtins]], [[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]].
