---
generated_at_commit: 3a2345d70025a730cf128e0f8c1b2e7d59d4109d
generated_at_date: 2026-12-23
covers_paths: [plugins/, ral/src/repl/plugin.rs, ral/src/repl/plugin/, ral/src/repl/keybinding.rs, ral/src/protocol/keys.rs, ral/src/protocol/plugin.rs, ral/src/engine/install.rs, ral/src/engine/ed_builtins.rs]
---

# Map: repl / plugins

**A plugin is a module exporting `plugin`, a function from its options to its manifest, `[name, adds]`; its handlers live engine-side, one table of its hooks and the editor state host-side, and the two meet only through dispatches one way and enquiries the other.** The rc links the module by `use`, applies `plugin`, and lists the manifest in `plugins:`. The manifest type is `docs/SPEC.md` §15.5, the events and key notation §15.6, the editor interface §15.7, and the author's guide `docs/PLUGINS.md`.

- `protocol/plugin.rs` — `PluginHook` (`plugin`, `at`, `on`: what the host is told of one hook, and whose `name` is its `HookName`), `Trigger` (an event or a `KeySpec`), `KeySpec` (whose `bind` refuses a bad or reserved key and yields a `KeyBinding` with compiled chords and guard), and `keybinding_refusal`.
- `protocol/keys.rs` — the frontend-neutral key vocabulary: `parse_key_notation` to `KeyChord`s; `FRONTEND_KEYS`, the one table of the frontend's own keys, each with the `FrontendKeyAction` it binds; `reserved_action`, through which `KeySpec::bind` refuses those keys and Ctrl-C and Ctrl-D, naming `protocol::failure::ReservedKeyAction`; and `builtin_action`, the editor's built-in at a chord.
- `engine/install.rs` — `RcPlan::add_plugins` folds the manifests, in list order, into the rc's plan: the hooks and command handlers the engine keeps and the `PluginHook`s the host is told (the rc's type guarantees every shape, so it checks only domains and handler clashes). `event_policy` fixes each event's policy. `RcPlan::apply` commits it all with the rest of the rc ([[invariants/the-rc-commits-nothing-until-judged-whole|the-rc-commits-nothing-until-judged-whole]]), and only a key's handler gets a leased terminal ([[invariants/only-a-keybinding-holds-the-terminal|only-a-keybinding-holds-the-terminal]]). Plugins live for the session; a new one needs a new session.
- `engine/ed_builtins.rs` — `ED_BUILTINS`, the `_ed-*` builtins. Those that ask the host check the grant (`Enquiry::flag`) before the first effect and put the rest as one enquiry; an editor operation is answered only in a hook with an editor context, the state cell in any plugin hook. `_ed-parse` asks the host (`EditorOp::Parse`) and `_ed-state` checks for an `FOValue` before sending `Enquiry::SetState` and attaches a hint to a non-data refusal ([[invariants/core-names-no-host|core-names-no-host]]). They are part of the REPL surface ([[map/repl/startup|startup]]).
- `plugin.rs` — `Plugins`, seated once in `ReplHost` from the boot answer: the hooks in precedence order (each a `Hook` with its plugin, name, trigger and strikes) and the state cells by plugin name. `on` gives an event's hooks, `claimant` the first binding whose guard allows, `bound_keys` the distinct sequences, `shadowed` the bindings that can never fire. `PluginRuntime`, behind a `Mutex`, is the editor's side: `EditorHooks`, `Keybindings` and `DeferredDiagnostics`. `run_buffer_change_hooks` and `run_complete_hooks` dispatch through `run_braked`, which runs a hook under a wall (`BUFFER_CHANGE`, `COMPLETE`), prints a fault and the breaker's notice at once through `ReplHost::above`, and turns a hook off after `STRIKES` failures in a row. The lock is never held across a dispatch.
- `keybinding.rs` — `dispatch_keybinding` dispatches a claimed binding's handler outside the readline borrow with a fresh context; `PendingKeybinding` (`plugin.rs`) names the hook by its place and the key. The rustyline side, `frontend/rustyline/keys.rs`, is on [[map/repl/frontend|frontend]].
- `plugin/editor.rs` — host-side editor types: `PluginContext` for one hook dispatch ([[map/repl/loop|loop]]), `EditorState`, and `PluginContext::apply` for one `EditorOp`. `apply` answers `parse` with `completion::parse_at` and `history` with `History::matching`, and refuses a highlight span of an unknown style, so a `HighlightSpan` carries its resolved escape. All offsets are character offsets.
- `plugins/` (repo root) — shipped plugin modules (`autosuggestion`, `fzf-*`, `zoxide`), `lib/fzf.ral`, and `shipped.ral`, a plain module exporting each one's `plugin` under the plugin's name, so an rc takes one `use` and an element `!{$_shipped[zoxide] [:, key: alt-z]}` each. The engine knows nothing of it. A plugin elsewhere is bound by `let [plugin: _p] = use …` and listed as `!{_p [:]}`.

## Hook events

The six events (`HookEvent`, declared once by `hook_events!` in core's `fact/hook.rs`) are fired from three places: `exec.rs::fire` and `pre_exec` for `pre-exec`, `post-exec` and `chpwd`; `prompt.rs::render` for `prompt`; the rustyline `Hinter` and `Completer` for `buffer-change` and `complete`. The rc is checked against each event's payload and result types ([SPEC §15.6](../../SPEC.md#156-hook-and-keybinding-events)); `complete` shares `CommandAt` with `_ed-parse`. Every plugin hook run is a `Program::Hook` dispatch through `ReplHost::run_plugin_hook`; a fault comes back labelled `plugin 'p' hook 'h'`, `h` the event or `key` and its notation.

## Tests

`booted` in `ral/src/testkit.rs` ([[map/repl|repl]]) sources an rc through a native hook with a `ReplHost`, and `dressed` builds that rc from hook handlers. `ral/tests/integration/cli/plugins.rs` drives plugins through a real rc and applies `docs/rc.example`; `install.rs`'s own tests pin the refusals and the hooks' names and hold `shipped.ral` to the files beside it.

## See also

[[map/repl/loop|loop]], [[map/repl/frontend|frontend]], [[design/builtins|builtins]], [[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]].
