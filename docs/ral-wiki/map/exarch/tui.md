---
generated_at_commit: 38cb312e9
generated_at_date: 2026-12-28
covers_paths: [exarch/src/tui.rs, exarch/src/tui/, vendor/edtui/]
---

# Map: exarch / tui

**The TUI is a window on the run, drawn on one UI thread with one `Scrollback` per agent.** The window is on [[map/exarch|exarch]] and its idea on [[design/window|window]]; see [[internals/session-record|session-record]] for what it reads.

- `tui.rs`: `enter` and the re-export of `run`; `LINGER` (90 s), `DEMOTE_IDLE` (5 min).
- `tui/tui_loop.rs`: `run`, the one life of a window, with an exarchate or over `Window::before`: it says how the window was `WindowExit`, to be followed by a model that was picked or by another exarchate or not at all, and returns the `WindowLog`; `ui_loop`, `leave` and `take_window_events`; `tui/terminal.rs`: `TerminalGuard`, terminal modes, `next_event`, stderr capture and external-editor handoff ([[map/repl/frontend|repl frontend]]).
- `tui/app.rs`: `App::hear` takes a `WindowEvent`; `App::{copy_line, copy_certified}` hold a copy until its line is certified; `key`, `KeyAction` and `Handoff` route input. `tui/commands.rs`: slash-command registry and `route_submit`; `ask` puts a question about the accounts to the exarchate, or before there is one answers it here, and `App::answered` shows the answer; `change_accounts` is `/login` and `/providers`, which a window on another machine refuses.
- `tui/tabs.rs`: `Tabs`, `Tab` and its `Life`; `tui/matrix.rs`: the multi-agent strip.
- `tui/scrollback.rs`: `Scrollback::{commit, render_window}`, the per-agent view over its slices, drawn under the unfinished text the window gives, thoughts and then prose. Its scrollback has no cap. A row is named by a `RowPos` (block, row within it), so a scroll position or a selection is not moved by what happens to other blocks; a rewind or a clear, after which other blocks may stand at those places, drops the selection. Rendered rows are a cache, `kept`: for at most `KEPT` (256) blocks, exactly what laying out the whole transcript would give them (`scrollback/tests/cache.rs` holds it to that). So a first frame, a resize and `/thinking` lay one screen, and a frame costs no more at 100,000 blocks than at 10,000; a selection draws what is not kept and copies all of it, though OSC 52 carries only its last 75 kB (`clipboard/`); `App::copy_text`, which every copy passes, then saves the whole in `copy.txt` in exarch's state folder, where the next long copy replaces it and no confined agent can write, and the corner names it. `tui/mirror.rs`: `Mirror` steps `Blocks<BlockState>`. `tui/export.rs`: `export_to` renders the slices of a stream of its own; `export_run` validates a run's record, living or not, and renders the selected agent.
- `tui/block.rs`: `BlockState`, the per-block slot holding a `BlockNote` and display settings, which draws a block's rows afresh; `Chrome`, the unrecorded rows; `RowAbove::collapse`, which trims leading blank rows between blocks. `tui/group.rs`, `tui/dial.rs`, `tui/diff.rs`: a burst's call group, the `Detail` dial and a patch block.
- `tui/render.rs`: `draw`, frame layout as a value and painting; the pin column is read once a frame from the window. `tui/row.rs`: `Row`, gutter apart from content. `tui/text.rs`, `tui/md.rs`, `tui/highlight.rs`: spans, markdown and ral highlighting. `tui/line.rs`: line builders that turn a `Card` or an `Event` into rows ([[map/exarch/cards|cards]]).
- `tui/rail.rs`: `RailKind`, the margin mark. `tui/palette.rs`: colour and width constants, `AgentSlot`, `AGENT_HUES`. `tui/gauge.rs`, `tui/fidelity.rs`, `tui/status.rs`: magnitude glyphs, context-pressure and echo grading, the status rule. The visual rules are [[design/transcript-graphic|transcript-graphic]].
- `tui/prompt.rs`, `tui/prompt/`: `PromptState` over `editor.rs` (the `edtui` wrapper), `history.rs` (`History`, persisted per user) and `search.rs`; `editor/` holds its completion popup, editing, geometry and navigation. `tui/paste_burst.rs`: `PasteBurst`, the unbracketed-paste heuristic. `vendor/edtui/` is the patched editor; its `PATCHES.md` lists the patches.
- `tui/gesture.rs`, `tui/select.rs`: mouse gestures as `Effect`s over immutable views, and selection geometry.
- `tui/overlay.rs`: the shared bezel. Overlays: `model_picker.rs` and `picker.rs` (`/model`, which shows the `AccountModels` that the exarchate says and gives a `PickByName`), `login.rs`, `providers.rs` ([[map/exarch/provider|provider]]), `rewind.rs` (`/rewind`), `runs.rs` (`/resume`, the earlier exarchates of the folder; Enter hands a name to the `Launcher` and the menu stays for a refusal; `d` calls `attach::dissolve` on a thread, whose `Job` lists anew). `tui/list.rs`: `List`, the highlight, the scrolling and the drawing that the last two share.
- `tui/banner.rs`: the opening art and the legend. `tui/resources.rs`: the TUI's own `/resources` rows.

## See also

[[design/agents|agents]], [[design/transcript-graphic|transcript-graphic]], [[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]].
