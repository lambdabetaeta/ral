---
generated_at_commit: 0faedf92056f18d60f3963378c0ac9cdf3056862
generated_at_date: 2026-12-23
covers_paths: [ral/src/repl/frontend.rs, ral/src/repl/frontend/, ral/src/engine/external_editor.rs, core/src/external_editor.rs, ral/src/repl/cursor.rs, ral/src/repl/completion.rs, ral/src/repl/complete.rs, ral/src/repl/highlight_style.rs]
---

# Map: repl / frontend

**`Frontend::read` is the one seam between the [[map/repl/loop|session]] and the line editor; `minimal.rs` and `rustyline.rs` implement it, and `completion.rs` is the frontend-neutral completer.** The line editor reaches the engine only through the transport it holds, never a `Shell`.

- `frontend.rs` — the `Frontend` trait, one method `read(&mut self, prompt)`, the `Read` it answers (`Line`, `Again`, `End(status)`), `EditBuffer` (its `cursor` a character offset, converted to bytes at the rustyline boundary), and `failed`, what a failed read comes to: a terminal that has gone (`EIO`) ends the session with 143. A frontend owns keybinding dispatch and the screen; the session sees neither.
- `frontend/minimal.rs` — `MinimalFrontend`: the terminal's line mode, a pipe or a file, with no raw mode and no plugin features; the one frontend that folds continuation lines (`joined`). On Unix `Lines` waits in `select` for stdin or a pipe that `forward_ambient` writes, and reads a byte at a time, since the next command owns every byte after the line.
- `frontend/rustyline.rs` — `RustylineFrontend`: completion, plugin keybindings, ghost text, highlights, and rustyline's own copy of the history for recall and search. `Validator` continues an incomplete buffer on Enter. `read` is `edit` (one read, of the buffer on top of `Keybindings::buffers`) and, where a key ended it, what the key makes of it: a line, shown in place of the one drawn, or a buffer pushed back (`edit_on`) and `Read::Again`. The drawn line is erased after a plugin's handler, which may draw below it, but before the external editor (`edit_outside`), which may print. The external editor's text loses one final line end. `ReadlineError::Signal` is `Again`, as `Interrupted` is. `new` attaches rustyline's external printer to `ReplHost::above`, and `edit` runs the rustyline call inside `Above::reading` ([[map/repl/loop|loop]]). rustyline's colour mode is forced, so that its highlighter runs under `NO_COLOR` too: `RalHelper` decides on colour, and `shown` picks the prompt without it.
- `frontend/rustyline/keys.rs` — the rustyline boundary of the key vocabulary: `bind` binds Ctrl-D (`CtrlDHandler`), one `RouterKeyHandler` per sequence the router holds, then exactly `FRONTEND_KEYS` (`protocol/keys.rs`): Ctrl-J and Shift/Alt-Enter insert a newline, and Ctrl-G and Ctrl-X Ctrl-E reach `ExternalEditorKey`. A key a hook answers leaves a `Pressed` and accepts the line ([[map/repl/plugins|plugins]]).
- `frontend/rustyline/wake.rs` (Unix) — `Wake`, which ends a read when a root cause arrives ([[internals/signals-and-gestures|signals-and-gestures]]).
- `session/boot.rs::create_frontend` — the `Surface` of `RcSettings` decides, but only `MinimalFrontend` will do unless stdin and stdout are terminals and the mode is not `Minimal`; it also stands in, with a warning, when rustyline fails to start ([[map/repl/loop|loop]]).
- `engine/external_editor.rs` — `_external-editor`, a native that is the value of the `external-editor` session hook and no name in any surface; it is registered with a leased terminal policy, attaches its own non-UTF-8 workspace hints via `Error::with_hint`, and runs through `ReplHost::run_hook`. `Workspace` is the private draft directory, judged under the session's grant.
- `core/src/external_editor.rs` — the editor contract ral and exarch share: `EditorCommand::select`, `admit_draft` and `read_draft` (bounded by `MAX_DRAFT_BYTES`), `after_cleanup`, returning `EditorCommandFailure` and `DraftFailure` directly.
- `completion.rs` — `complete(line, pos, &Sources) -> (replace_from, Vec<Candidate>)`; `parse_at` derives the shared `CommandAt` for `_ed-parse` and plugin `complete` hooks, including the lexer-derived `prefix` and the written word's character span `offset..end` ([SPEC §15.7](../../SPEC.md#157-the-editor-plugin-interface)); `Sources` caches the engine's name readings. Name prefix first, then fuzzy (`ral_core::text::rank`).
- `complete.rs` — `RalHelper`, the rustyline adapter: plugin `complete` hooks first, else `completion::complete`. rustyline is given one text at most (`type Candidate = String`); an ambiguous word's `display`s are printed above the prompt by `above::listed`. Ghost text and highlights come from what plugin `buffer-change` hooks last produced. The line and the ghost text reach the terminal through `painted`, which paints each span's resolved escape and leaves out every character `ral_core::syntax::is_hidden` holds for; rustyline still measures those, so the cursor may be off. `listed` spells names through `printable`.
- `highlight_style.rs` — `STYLES`, the legal highlight styles, with `style_names` and `style_ansi`, which the host resolves a plugin's styles through.
- `cursor.rs` — `partial_line_marker` before each prompt, `erase_drawn` after a re-edit, and `size`, the screen's columns and rows.

The pty harness is `ral/tests/integration/common/pty.rs` (`PtySession`), driven by `ral/tests/integration/cli/prompt/`.

## See also

[[map/repl/plugins|plugins]], [[map/repl/loop|loop]], [[map/exarch/frontend|exarch frontend]].
