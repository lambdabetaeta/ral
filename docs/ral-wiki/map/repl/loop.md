---
generated_at_commit: 41a1ca7e
generated_at_date: 2026-12-13
covers_paths: [ral/src/repl.rs, ral/src/repl/session.rs, ral/src/repl/session/, ral/src/repl/exec.rs, ral/src/repl/host.rs, ral/src/repl/enquiry.rs, ral/src/repl/prompt.rs, ral/src/repl/config.rs, ral/src/repl/config/, ral/src/repl/theme.rs, ral/src/repl/errfmt.rs, ral/src/surface.rs]
---

# Map: repl / loop

**The REPL holds no `Shell`: a `Session` boots an in-process `IdentityTransport` and every line, prompt and hook is one dispatch through `ReplHost`, so what the REPL can do is exactly what the [[design/engine-protocol|engine protocol]] carries.** Every read of engine state is a typed probe.

- `repl.rs` — module root; `run_interactive` boots a `Session` and drives it to an `ExitCode`.
- `session.rs` — `Session` owns the transport, `ReplHost`, the boxed [[map/repl/frontend|`Frontend`]], the `pending` re-edit buffer and the exit code. `boot` boots the transport, dispatches the `_ral-boot` hook ([[map/repl/startup|startup]]), then the rc's `startup` hook if it set one. `iterate` is one cycle: stop if the engine reports `session_ended`, announce settled workers, render the prompt, `read`, then act on the `Read`. `Drop` flushes history and names workers still running.
- `session/boot.rs` — process-level setup before the engine: `setup_signals` and `claim_terminal` (`TerminalClaim`), `setup_panic_hook` (restores the terminal, writes a crash log), `create_frontend`. The signal table and what a signal raises are in [[internals/signals-and-gestures|signals-and-gestures]].
- `exec.rs` — `step` is the per-line entry: `pre_exec` hooks, `line_run` (the `Run`, leased terminal), `ReplHost::dispatch`, then `chpwd` and `post-exec` through `fire`. `print_result` renders an `Ok` value; any other ending prints the report's `rendered`. Endings and their statuses are [[design/endings|endings]].
- `host.rs` — `ReplHost`, the `Host` every dispatch goes through: `dispatch`, `run_hook` and `run_plugin_hook` answer an `Outcome` (`Settled`, `Exited`, `Faulted`, `Walled`, `Stopped`). Its `DeferredSink` impl prints a worker's surfaced lines above the prompt and holds `done` events for `announce_settled`. `teardown_notice` names workers alive at exit.
- `enquiry.rs` — the closed vocabulary of enquiries the host answers: `` `repl-editor `` (`EditorOp`), `` `repl-plugin `` (`PluginNote`), `` `repl-clipboard `` (`ClipboardReq`), and the `Gated` trait that names the grant each needs ([[map/repl/plugins|plugins]]).
- `prompt.rs` — `render` dispatches the `Session/"prompt"` hook, then folds plugin `prompt` hooks over the result; `install_default_prompt` registers the `❯ ` prompt when the rc set none.
- `config.rs`, `config/source.rs` — the rc: `rc` locates it, `source_rc_file` evaluates it in the engine inside the boot builtin, `RcPlan::decode` judges its settings and `RcPlan::apply` commits them, answering `RcSettings`; `DEFAULT_RC` is the first-run skeleton and `dirs_history` the history path. The rc's keys and types are `docs/SPEC.md` §15.3; its judge-then-commit order is [[invariants/the-rc-commits-nothing-until-judged-whole|the-rc-commits-nothing-until-judged-whole]].
- `theme.rs` — `OutputTheme`, the value prefix and colour, validated at the rc.
- `errfmt.rs` — `report_failed_load`, the one printer for a failed rc, profile or plugin load, and the plugin notices.
- `surface.rs` — how both ral frontends print a `` `watch `` line and the note for a dropped surfaced value.

## See also

[[map/repl/plugins|plugins]], [[map/repl/frontend|frontend]], [[internals/a-run-end-to-end|a-run-end-to-end]], [[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]].
