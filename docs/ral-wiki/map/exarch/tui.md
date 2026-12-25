---
generated_at_commit: 1077f1371
generated_at_date: 2026-12-25
covers_paths: [exarch/src/tui.rs, exarch/src/tui/, vendor/edtui/]
---

# Map: exarch / tui

**The TUI is a window on the run, drawn on one UI thread with one `Scrollback` per agent.** The window is on [[map/exarch|exarch]] and its idea on [[design/window|window]]; see [[internals/session-record|session-record]] for what it reads.

- `tui.rs`: `enter` and re-exports `before`, `run` and `report`; `LINGER` (90 s), `DEMOTE_IDLE` (5 min).
- `tui/tui_loop.rs`: `run`, which says how the window was `Left`, `ui_loop`, `leave`, `take_news` and `report`; `tui/terminal.rs`: `TerminalGuard`, terminal modes, `next_event`, stderr capture and external-editor handoff ([[map/repl/frontend|repl frontend]]).
- `tui/before.rs`: `before`, the same loop and `App` before there is a run, over `Window::before`, going on while the run is begun on another thread; `Before` is the model chosen so far, the message that waits for one, and what stops the start ([[design/window|window]]).
- `tui/app.rs`: `App::hear` takes the window's `News`; `App::{copy_line, copy_certified}` hold a copy until its line is certified; `key`, `KeyAction` and `Handoff` route input. `tui/commands.rs`: slash-command registry and `route_submit`; `Accounts` are the commands that an attached window refuses.
- `tui/tabs.rs`: `Tabs`, `Tab` and its `Life`; `tui/matrix.rs`: the multi-agent strip.
- `tui/scrollback.rs`: `Scrollback::{commit, render_window}`, the per-agent view over its slices, drawn under the unfinished text the window gives, thoughts and then prose. `tui/mirror.rs`: `Mirror` steps `Blocks<Face>`. `tui/export.rs`: `export_to` renders the slices of a stream of its own; `export_run` validates a run's record, living or not, and renders the selected agent.
- `tui/block.rs`: `Face`, the per-block slot holding gloss, dials and render memo; `Chrome`, the unrecorded rows; `Above::seam`, the blank between blocks. `tui/group.rs`, `tui/dial.rs`, `tui/diff.rs`: a burst's call group, the `Detail` dial and a patch block.
- `tui/render.rs`: `draw`, frame layout as a value and painting; the pin column is read once a frame from the window. `tui/row.rs`: `Row`, gutter apart from content. `tui/text.rs`, `tui/md.rs`, `tui/highlight.rs`: spans, markdown and ral highlighting. `tui/line.rs`: line builders that turn a `Card` or an `Event` into rows ([[map/exarch/cards|cards]]).
- `tui/rail.rs`: `RailKind`, the margin mark. `tui/palette.rs`: colour and width constants, `AgentSlot`, `AGENT_HUES`. `tui/gauge.rs`, `tui/fidelity.rs`, `tui/status.rs`: magnitude glyphs, context-pressure and echo grading, the status rule. The visual rules are [[design/transcript-graphic|transcript-graphic]].
- `tui/prompt.rs`, `tui/prompt/`: `PromptState` over `editor.rs` (the `edtui` wrapper), `history.rs` (`History`, persisted per user) and `search.rs`; `editor/` holds its completion popup, editing, geometry and navigation. `tui/paste_burst.rs`: `PasteBurst`, the unbracketed-paste heuristic. `vendor/edtui/` is the patched editor; its `PATCHES.md` lists the patches.
- `tui/gesture.rs`, `tui/select.rs`: mouse gestures as `Effect`s over immutable views, and selection geometry.
- `tui/overlay.rs`: the shared bezel. Overlays: `model_picker.rs` and `picker.rs` (`/model`), `login.rs`, `providers.rs` ([[map/exarch/provider|provider]]), `rewind.rs` (`/rewind`), `runs.rs` (`/resume`, the earlier exarchates of the folder; Enter hands over a name and the menu stays for a refusal). `tui/list.rs`: `List`, the highlight, the scrolling and the drawing that the last two share.
- `tui/banner.rs`: the opening art and the legend. `tui/resources.rs`: the TUI's own `/resources` rows.

## See also

[[design/agents|agents]], [[design/transcript-graphic|transcript-graphic]], [[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]].
