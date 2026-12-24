# Only a keybinding holds the terminal

**Of all plugin hook runs, only a keybinding handler holds the terminal; every event hook runs with terminal access denied.**

## Why

A keybinding is a gesture the user waits on, with the line editor out of the way. The events fire around every line and on every keystroke; one that took the terminal would draw over the prompt or a running command. A plugin that wants a full-screen program (`_ed-tui`) therefore binds it to a key.

## Where

- `event_policy` (`ral/src/engine/plugins.rs`) gives every `HookEvent` a denied policy (`prompt()`, which captures, for `prompt`, `captured().aside()` for `buffer-change` and `complete`); only the `` `key `` arm of `Plan::add` passes `DefaultPolicy::leased()`.
- `Mooring::lend_terminal` (`core/src/shell/runtime/mooring.rs`) is `Some` only under `Leased`, so `_ed-tui` (`ral/src/engine/ed_builtins.rs`) fails with `NoTerminalToLend` in any other hook, a nested `_ed-tui` included. An input line holds the terminal too, and is no hook.
- Pinned by `tui_fails_without_a_terminal_to_lend` (`ral/src/engine/ed_builtins.rs`); the policy table itself has no test of its own.

## See also

[[map/repl/plugins|plugins]], [[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]].
