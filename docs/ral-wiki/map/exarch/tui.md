---
generated_at_commit: b25c844d9
generated_at_date: 2026-12-23
covers_paths: [exarch/src/tui.rs, exarch/src/tui/, vendor/edtui/]
---

# Map: exarch / tui

**The TUI draws the run feed on one UI thread using one `Scrollback` per agent.** The feed and port are on [[map/exarch/frontend|frontend]]; see [[internals/session-record|session-record]] for projection and catch-up.

- `tui.rs`: `enter` and re-exports `choose`, `run` and `report`; `LINGER` (90 s), `DEMOTE_IDLE` (5 min).
- `tui/tui_loop.rs`: `run`, `ui_loop`, `dispatch` and `report`; `tui/terminal.rs`: `TerminalGuard`, terminal modes, stderr capture and external-editor handoff ([[map/repl/frontend|repl frontend]]).
- `tui/app.rs`: `App::{commit, born, transient}` folds feed events; `App::copy_ready` certifies the focused pane before a copy; `key`, `KeyAction` and `Handoff` route input. `tui/commands.rs`: slash-command registry and `route_submit`.
- `tui/tabs.rs`: `Tabs`, `Tab` and its `Life`; `tui/matrix.rs`: the multi-agent strip.
- `tui/scrollback.rs`: `Scrollback::{commit, catch_up, recall}`, the per-agent view over a run cursor. `tui/mirror.rs`: `Mirror` steps `Blocks<Face>`. `tui/export.rs`: `export_to` renders a live snapshot; `export_run` validates a run's record, living or not, and renders the selected agent.
- `tui/block.rs`: `Face`, the per-block slot holding gloss, dials and render memo; `Chrome`, the unrecorded rows. `tui/group.rs`, `tui/dial.rs`, `tui/diff.rs`: a burst's call group, the `Detail` dial and a patch block.
- `tui/render.rs`: `draw`, frame layout as a value and painting; the pin column is read once a frame from `Port::pins`. `tui/row.rs`: `Row`, gutter apart from content. `tui/text.rs`, `tui/md.rs`, `tui/highlight.rs`: spans, markdown and ral highlighting. `tui/line.rs`: line builders that turn a `Card` into rows ([[map/exarch/cards|cards]]).
- `tui/rail.rs`: `RailKind`, the margin mark. `tui/palette.rs`: colour and width constants, `AgentSlot`, `AGENT_HUES`. `tui/gauge.rs`, `tui/fidelity.rs`, `tui/status.rs`: magnitude glyphs, context-pressure and echo grading, the status rule. The visual rules are [[design/transcript-graphic|transcript-graphic]].
- `tui/prompt.rs`, `tui/prompt/`: `PromptState` over `editor.rs` (the `edtui` wrapper), `history.rs` (`History`, persisted per user) and `search.rs`; `editor/` holds its completion popup, editing, geometry and navigation. `tui/paste_burst.rs`: `PasteBurst`, the unbracketed-paste heuristic. `vendor/edtui/` is the patched editor; its `PATCHES.md` lists the patches.
- `tui/gesture.rs`, `tui/select.rs`: mouse gestures as `Effect`s over immutable views, and selection geometry.
- `tui/overlay.rs`: the shared bezel. Overlays: `model_picker.rs` and `picker.rs` (`/model`), `login.rs`, `providers.rs` ([[map/exarch/provider|provider]]), `rewind.rs` (`/rewind`).
- `tui/banner.rs`: session card and legend. `tui/resources.rs`: frontend-owned rows appended to `/resources`.

## See also

[[design/agents|agents]], [[design/transcript-graphic|transcript-graphic]], [[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]].
