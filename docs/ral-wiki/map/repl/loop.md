---
generated_at_commit: 0faedf92056f18d60f3963378c0ac9cdf3056862
generated_at_date: 2026-12-23
covers_paths: [ral/src/repl.rs, ral/src/repl/session.rs, ral/src/repl/session/, ral/src/repl/exec.rs, ral/src/repl/host.rs, ral/src/repl/history.rs, ral/src/repl/above.rs, ral/src/repl/prompt.rs, ral/src/surface.rs, ral/src/protocol/enquiry.rs, ral/src/protocol/rc.rs, ral/src/engine/boot.rs, ral/src/engine/rc.rs, ral/src/engine/rc/]
---

# Map: repl / loop

**The REPL holds no `Shell`: a `Session` boots an in-process `IdentityTransport` and every line, prompt and hook is one dispatch through `ReplHost`, so what the REPL can do is exactly what the [[design/engine-protocol|engine protocol]] carries.** Every read of engine state is a typed probe.

- `repl.rs` — module root; `run_interactive` boots a `Session` and drives it to an `ExitCode`.
- `session.rs` — `Session` owns the transport, `ReplHost`, the boxed [[map/repl/frontend|`Frontend`]], the `pending` re-edit buffer, the rc's `theme` and `prompt` flag, and the exit code. `boot` boots the transport, dispatches the `boot` hook ([[map/repl/startup|startup]]), then the rc's `startup` hook if it set one. `iterate` is one cycle: stop if the engine reports `session_ended`, announce settled workers, render the prompt, `read`, then act on the `Read`; a line is recorded in the history before it runs. `Drop` names workers still running.
- `session/boot.rs` — process-level setup before the engine: `setup_signals` and `claim_terminal` (`TerminalClaim`), `setup_panic_hook` (restores the terminal, writes a crash log), `open_history`, `create_frontend`. The signal table and what a signal raises are in [[internals/signals-and-gestures|signals-and-gestures]].
- `exec.rs` — `step` is the per-line entry: `pre_exec` hooks, `line_run` (the `Run`, leased terminal), `ReplHost::dispatch`, then `chpwd` and `post-exec` through `fire`. `print_result` suppresses `Unit`, prints `String` as text and `Bytes` raw, and uses `data::print::pretty_print` with the REPL's `PrintParams` for other values. `step` returns an explicit exit's code and prints the report's `rendered` for failures. See [[design/endings|endings]].
- `host.rs` — `ReplHost::dispatch` runs a `ReplCall<'a>` and returns the report result and updated `PluginContext`, if any. `ReplCall` implements `carrier::Host` and holds that dispatch's editor context. `run_hook` and `run_plugin_hook` return a `HookResult` with an `Outcome` (`Settled`, `Exited`, `Faulted`, `Walled`, `Stopped`). `ReplCall::surface` delegates to `ReplHost::render` (`surface.rs`); `ReplHost` implements `DeferredSink` and collects completions for `announce_settled`. `teardown_notice` names workers alive at exit.
- `above.rs` — `Above`, held by `ReplHost`: what is printed while a line is edited (a worker's lines, a settled worker's note, hook faults, completion lists). Nothing that prints waits on the editor for good: during `reading` text joins a queue that one thread alone hands to rustyline's printer, a writer finding `WAITING` texts is held for `HELD` at most, and the reading thread never; otherwise text goes to stdout. `listed` lays out completions.
- `history.rs` — `History`, held by `ReplHost`: the entries, and the file they are appended to through `OwnDir::append`. `open` reads the last `TAIL` bytes, `record` enters a line, `matching` answers `_ed-history`.
- `protocol/enquiry.rs` — the closed vocabulary of enquiries the host answers: `` `repl-editor `` (`EditorOp`), `` `repl-plugin `` (the plugin's `Manifest` itself), `` `repl-clipboard `` (`ClipboardReq`), and the `Gated` trait that names the grant each needs ([[map/repl/plugins|plugins]]).
- `prompt.rs` — `DEFAULT_PROMPT` is the front-end's constant; no hook is registered for it. `render(t, host, rc_prompt)` dispatches `Session/"prompt"` only when the rc set one, else starts from `DEFAULT_PROMPT`, then folds plugin `prompt` hooks over the result.
- `protocol/rc.rs` — what the rc settles for a front-end: `RcSettings` (`edit_mode`, `bell`, `surface`, `theme`, `prompt`, `startup`), `Surface`, `Keymap` and `OutputTheme`, the value prefix and colour.
- `engine/boot.rs` — `_ral-boot`, the native that is the `boot` session hook's value and no name in any surface: the first run of every session. It sources the rc unless `no-rc` (batch sets it), applies `--recursion-limit` and `--capabilities`, and answers a `BootAnswer`. The hook is spent on its first call.
- `engine/rc.rs`, `engine/rc/source.rs` — the rc: `rc` locates it, `source_rc_file` evaluates it inside the boot native, `RcPlan::decode` judges its settings (`decode_theme` reads `theme:` into `OutputTheme`) and `RcPlan::apply` commits them, answering `RcSettings`; `DEFAULT_RC` is the first-run skeleton. A failed rc, profile or plugin load (`LoadError`) is printed by `report_failed_load` (`engine.rs`). The rc's keys and types are `docs/SPEC.md` §15.3; its judge-then-commit order is [[invariants/the-rc-commits-nothing-until-judged-whole|the-rc-commits-nothing-until-judged-whole]].
- `surface.rs` — how both ral frontends print a `` `watch `` line and the note for a dropped surfaced value.

## See also

[[map/repl/plugins|plugins]], [[map/repl/frontend|frontend]], [[internals/a-run-end-to-end|a-run-end-to-end]], [[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]].
