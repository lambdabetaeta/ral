---
generated_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
generated_at_date: 2026-12-20
covers_paths: [exarch/src/tui.rs, exarch/src/tui/, vendor/edtui/]
---

# Map: exarch / tui

**The TUI is a fold of the host's feed drawn on one UI thread; this page points at its loop, app state, renderer, rail, palette and input files.** It is not a `bus::Sink`: it drains the feed on its render cadence and steps one `Scrollback` per agent from each commit ([[internals/session-record|session-record]]). It owns presentation, never agent liveness, and addresses agents only through `Port` ([[map/exarch/frontend|frontend]]).

- `tui.rs`: `enter` (the terminal guard), re-exports `choose` (the model picker before a session) and `run`; the constants `LINGER`, `DEMOTE_IDLE`.
- `tui/tui_loop.rs`: `run` and `ui_loop`, which drain the feed and UI jobs, poll overlays, route input through `App`, and return `Leaving`. `tui/terminal.rs`: `TerminalGuard`, raw mode, alternate screen, paste and mouse modes, Unix stderr redirection (`rustix::stdio::dup2_stderr`), panic restore, and the external-editor hand-off, whose command `core/src/external_editor.rs` splits with `shlex` on Unix and `CommandLineToArgvW` on Windows ([[map/repl/frontend|repl frontend]]).
- `tui/app.rs`: `App`, the one state value: tabs, scrollbacks, prompt, overlays and gesture state. It folds `Signal`s through `App::commit`, `born` and `transient`, and routes keys through `App::key` into `KeyAction` and `Handoff`. `tui/commands.rs`: the slash-command registry and `route_submit`.
- `tui/tabs.rs`: `Tabs::born` opens a `Tab` for a fleet announcement; `Tab` holds the TUI's `Status` and `Life`. `tui/matrix.rs`: the multi-agent strip, a projection of tabs and scrollbacks keyed by agent identity.
- `tui/scrollback.rs`: `Scrollback`, the per-agent view: a cursor over the log (`Scrollback::commit`, `catch_up`), incremental layout, live tails and the synced watermark. `tui/mirror.rs`: `Mirror`, which steps the view fold's `Blocks<Face>` and glosses what a step touched. `tui/export.rs`: `export_to` and `inactive_snapshot`, the plain-text render of a `Snapshot` through `Mirror`.
- `tui/block.rs`: `Face`, the per-block slot holding gloss, dials and render memo; `Chrome`, the unrecorded rows. `tui/group.rs`, `tui/dial.rs`, `tui/diff.rs`: a burst's call group, the `Detail` dial and a patch block.
- `tui/render.rs`: `draw`, frame layout as a value and painting. `tui/row.rs`: `Row`, gutter apart from content. `tui/text.rs`, `tui/md.rs`, `tui/highlight.rs`: spans, markdown and ral highlighting. `tui/line.rs`: line builders that turn a `Card` into rows ([[map/exarch/cards|cards]]).
- `tui/rail.rs`: `RailKind`, the margin mark. `tui/palette.rs`: colour and width constants, `AgentSlot`, `AGENT_HUES`. `tui/gauge.rs`, `tui/fidelity.rs`, `tui/status.rs`: magnitude glyphs, context-pressure and echo grading, the status rule. The visual rules are [[design/transcript-graphic|transcript-graphic]].
- `tui/prompt.rs`, `tui/prompt/`: `PromptState` over `editor.rs` (the `edtui` wrapper), `history.rs` (`History`, persisted per user) and `search.rs`. `tui/paste_burst.rs`: `PasteBurst`, the unbracketed-paste heuristic. `vendor/edtui/` is the patched editor; its `PATCHES.md` lists the patches.
- `tui/gesture.rs`, `tui/select.rs`: mouse gestures as `Effect`s over immutable views, and selection geometry.
- `tui/overlay.rs`: the shared bezel. Overlays: `model_picker.rs` and `picker.rs` (`/model`), `login.rs`, `providers.rs` ([[map/exarch/provider|provider]]), `rewind.rs` (`/rewind`).
- `tui/banner.rs`: session card and legend. `tui/resources.rs`: frontend-owned rows appended to `/resources`.

## See also

[[design/agents|agents]], [[design/transcript-graphic|transcript-graphic]], [[invariants/a-key-stops-a-job-never-an-agent|a-key-stops-a-job-never-an-agent]].
