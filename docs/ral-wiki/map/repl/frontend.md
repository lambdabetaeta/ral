---
generated_at_commit: 5068104a
generated_at_date: 2026-12-14
covers_paths: [ral/src/repl/frontend.rs, ral/src/repl/frontend/, ral/src/repl/external_editor.rs, core/src/external_editor.rs, ral/src/repl/cursor.rs, ral/src/repl/completion.rs, ral/src/repl/complete.rs, ral/src/repl/highlight_style.rs]
---

# Map: repl / frontend

**`Frontend::read` is the one seam between the [[map/repl/loop|session]] and the line editor; `minimal.rs` and `rustyline.rs` implement it, and `completion.rs` is the frontend-neutral completer.** A frontend reaches the engine only through the transport `read` is handed, never a `Shell`.

- `frontend.rs` — the `Frontend` trait (`read`, `add_history`, `save_history`, `printer`), the `Read` event (`Line`, `Edit`, `Interrupt`, `End(status)`), `EditBuffer` (its `cursor` a character offset, converted to bytes at the rustyline boundary), and `Surface`. The frontend owns plugin sync, keybinding dispatch and erasing an abandoned edit.
- `frontend/minimal.rs` — `MinimalFrontend`: canonical stdin, no raw mode, no plugin features; the one frontend that folds continuation lines (`join_continuation`).
- `frontend/rustyline.rs` — `RustylineFrontend`: completion, plugin keybindings, ghost text, highlights, history. `Validator` continues an incomplete buffer on Enter; `read` binds exactly `FRONTEND_KEYS` after each plugin sync: Ctrl-J and Shift/Alt-Enter insert a newline, and Ctrl-G and Ctrl-X Ctrl-E reach `ExternalEditorKey`, which runs the `external-editor` hook and returns `Read::Edit`; `printer` prints above the live prompt.
- `frontend/input.rs` (Unix) — `Input`, the one stdin reader, its `Shutdown` handle, and the `Reading` guard that registers the reading thread for interruption ([[internals/signals-and-gestures|signals-and-gestures]]).
- `session/boot.rs::create_frontend` — `MinimalFrontend` under `RAL_INTERACTIVE_MODE=minimal` or when rustyline fails to start; otherwise the `Surface` decides.
- `external_editor.rs` — the `_external-editor` builtin and the `external-editor` session hook, registered with a leased terminal policy and run through `ReplHost::run_hook`; `Workspace` is the private draft directory, judged under the session's grant.
- `core/src/external_editor.rs` — the editor contract ral and exarch share: `EditorCommand::select`, `admit_draft` and `read_draft` (bounded by `MAX_DRAFT_BYTES`), `after_cleanup`.
- `completion.rs` — `complete(line, pos, &Sources) -> (replace_from, Vec<Candidate>)`; `parse_at` reads the command around the cursor for `_ed-parse` and plugin `complete` hooks; `Sources` caches the engine's name readings. Name prefix first, then fuzzy (`ral_core::text::rank`).
- `complete.rs` — `RalHelper`, the rustyline adapter: plugin `complete` hooks first, else `completion::complete`; ghost text and highlights come from what plugin `buffer-change` hooks last produced.
- `highlight_style.rs` — `STYLES`, the legal highlight styles `_ed-highlight` checks against.
- `cursor.rs` — `partial_line_marker` before each prompt, `erase_drawn` after a re-edit.

The pty harness is `ral/tests/integration/common/pty.rs` (`PtySession`), driven by `ral/tests/integration/cli/prompt/`.

## See also

[[map/repl/plugins|plugins]], [[map/repl/loop|loop]], [[map/exarch/frontend|exarch frontend]].
