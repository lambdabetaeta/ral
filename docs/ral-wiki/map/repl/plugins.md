---
generated_at_commit: 6c9cd2106937b7b4ad62801b165bd1dc46b52815
generated_at_date: 2026-12-23
covers_paths: [plugins/, ral/src/repl/plugin.rs, ral/src/protocol/keys.rs, ral/src/protocol/plugin.rs, ral/src/engine/plugins.rs, ral/src/engine/ed_builtins.rs]
---

# Map: repl / plugins

**A plugin is a manifest, `[name, adds]`; its handlers live engine-side, one table of its hooks and their state cells host-side, and the two meet only through dispatches one way and enquiries the other.** A module exports it as `plugin`, or a function from options to it; `<config>/ral/plugins.ral`, a host file of the one key `plugins`, links the module by `use` and lists the manifest. A function takes its options as a list of tags and folds over them from its defaults, one `case` arm an option, so `case` closes their type. The manifest type is `docs/SPEC.md` §25.1, the events, payloads, results and key notation §25.5, the `_ed-*` builtins §25.6, and the author's guide `docs/PLUGINS.md`.

- `protocol/plugin.rs` — `PluginHook` (`plugin`, `place`, `at`, `on`: what the host is told of one hook, whose `name` is its `HookName` and whose `sees_the_line` marks the keys and the `buffer-change` and `complete` hooks), `Trigger` (an event or a `KeySpec`), `KeySpec` (whose `bind` refuses a bad or reserved key and yields a `KeyBinding` with compiled chords and guard), and `keybinding_refusal`.
- `protocol/keys.rs` — the frontend-neutral key vocabulary: `parse_key_notation` to `KeyChord`s; `FRONTEND_KEYS`, the one table of the frontend's own keys, each with the `FrontendKeyAction` it binds; `reserved_action`, through which `KeySpec::bind` refuses those keys and Ctrl-C and Ctrl-D, naming `protocol::failure::ReservedKeyAction`; and `builtin_action`, the editor's built-in at a chord.
- `engine/plugins.rs` — `source_plugins_file` sources `plugins.ral` after the rc, under the rc's `env:` and `let`s, by the rc's own `evaluated` and `or_default`; the file's `let`s are not published, and an absent file is no plugins. `Plan::vet` folds the manifests, in list order, into the hooks and command handlers the engine keeps and the `PluginHook`s the host is told (the file's type guarantees every shape, so it checks only domains and handler clashes); all are committed together, or none, and the rc stands either way ([[invariants/the-rc-commits-nothing-until-judged-whole|the-rc-commits-nothing-until-judged-whole]]). `event_policy` fixes each event's policy, and only a key's handler gets a leased terminal ([[invariants/only-a-keybinding-holds-the-terminal|only-a-keybinding-holds-the-terminal]]). Plugins live for the session; a new one needs a new session.
- `engine/ed_builtins.rs` — `ED_BUILTINS`, the six `_ed-*` builtins: the operations whose answer is needed ([[design/builtins|builtins]]). `_ed-history`, `_ed-state` and `_ed-clipboard` are each an enquiry under the grant `Enquiry::flag` names; `_ed-parse` (`command_at`) and `_ed-hyperlink` are answered in the engine; `_ed-tui` borrows the terminal from its mooring. `_ed-state` admits the stored cell against the call's type before the updater runs. They are part of the REPL's builtins ([[map/repl/startup|startup]]).
- `plugin.rs` — `Plugins`, seated once in `ReplHost` from the boot answer: the hooks in precedence order (each a `Hook` with its plugin, place, name, trigger and strikes) and the state cells by place in `plugins:`. `on` gives an event's hooks, `claimant` the first binding whose guard allows, `bound_keys` the distinct sequences, `shadowed` the bindings that can never fire. `marks` and `candidates` run the editing path's hooks through `run_braked`: a wall (`BUFFER_CHANGE`, `COMPLETE`), faults and notices through `ReplHost::above`, and a hook off after `STRIKES` failures in a row. No lock is held across a dispatch.
- `plugins/` (repo root) — shipped plugin modules (`autosuggestion`, `fzf-*`, `zoxide`), `lib/fzf.ral`, and `shipped.ral`, a plain module exporting each one's `plugin` under the plugin's name, so the plugins file takes one `use` and an element each, `$p[autosuggestion]` or ``!{$p[zoxide] [`key alt-z]}``. The engine knows nothing of it.

## Hook events

The six events (`HookEvent`, declared once by `hook_events!` in core's `fact/hook.rs`) are fired from three places: `exec.rs` (`pre_exec`, `fire`) for `pre-exec`, `post-exec` and `chpwd`; `prompt.rs::render` for `prompt`; `complete.rs`, through `marks` and `candidates`, for `buffer-change` and `complete`. Each payload and result is a type in `fact/hook.rs` (`Line`, `Mark`, `Completion`, `Next`, …), read by checker and host alike. Every plugin hook run, a key's included, is a `Program::Hook` dispatch through `ReplHost::fire`, which answers the typed result or a fault naming plugin and hook.

## Tests

`booted` in `ral/src/testkit.rs` ([[map/repl|repl]]) sources an rc and a plugins file through a native hook with a `ReplHost`, and `dressed` builds that file from hook handlers. `ral/tests/integration/cli/plugins.rs` drives plugins through real startup files and applies `docs/rc.example` and `docs/plugins.example.ral`; `engine/plugins.rs`'s own tests pin the refusals, the hooks' names and the options' defaults, and hold `shipped.ral` to the files beside it.

## See also

[[map/repl/loop|loop]], [[map/repl/frontend|frontend]], [[design/builtins|builtins]], [[invariants/a-function-has-fixed-arity|a-function-has-fixed-arity]].
