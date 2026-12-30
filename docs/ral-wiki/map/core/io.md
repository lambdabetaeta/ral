---
generated_at_commit: 8455028c1
generated_at_date: 2026-12-30
covers_paths: [core/src/io/, core/src/io.rs]
---

# Map: core / io

**`io/` carries a run's bytes and the terminal's capabilities: sinks, sources, edges and the terminal; this page points at its files.** The foreground authority over the terminal is a lease in `process/terminal/` ([[map/core/process|process]], [[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]]); `io` only reads whether the permit withholds a source. Length-prefixed engine frames live in `protocol/frame.rs` ([[map/core/engine-protocol|engine-protocol]]).

## Files

- `state.rs` — `Io`, a shell's three streams, and `IoPatch`, the swap a redirect or capture applies ([[map/core/shell-state|shell-state]]). `streams.rs` — `Streams<T>`, one `T` per output stream.
- `source.rs` — `Source`, a stage's byte input: `Terminal` (the inherited fd 0), `Empty` (immediate EOF, no fall-through to fd 0) and `Reader` (a pipe or file). `Source::reader` hands out a duplicate and never takes the source; a `SourceReader` is a bare descriptor, read only once `interruptible` has bound it to a scope; `Source::offered` replaces a withheld `Terminal` with `Empty`.
- `sink.rs` — `Sink`, byte output and destination identity; `takes_color`, the one question `_ansi-ok`, `help` and `explain` ask before colouring (some branch is ral's own stdout or a `Sink::Prompt`, the capture of a prompt hook's run, and `terminal::ui_color`); `Sink::Pipe` carries the writing stage's `ScopeNode` for `write_sliced`. `write_under` writes to any sink under a scope; `write_stdout` is fd 1's, and `say` writes ral's own words, as `errln!` and `outln!` do. A watched line's `LineFn` is given the scope too. `ByteBuffer` keeps a capped prefix plus the total of its stream, `Sink::lose` adding what was lost before it arrived, and `Retained` is whole iff they agree ([[design/capture|capture]]); in JSON it is that prefix in base64 and the total ([[map/core/transport|transport]]).
- `edge.rs` — `Edge`, which marks an interior pipe's reader as finished, shared by its writer and the collector ([[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]]).
- `child.rs` — `Connection` binds child descriptors, and `child/enclosed.rs` (Unix) keeps terminals out of a confined program's; `PendingDrains` owns readers before threads start. `Drains` exposes `join_under`, `finish_cut` and Linux `hand_off` ([[internals/output-capture-and-detachment|output capture and detachment]]).
- `poll.rs` — `pending_bytes`, the shared unread-pipe probe; Unix `poll_slice` and Windows `Interrupter` and `aborted` support scoped waits, and `blocking` makes one call that may block, under the scope an interrupt of it is judged by ([[internals/cancellation|cancellation]]).
- `regime.rs` — `RunIo` and `RunStdin`, what a run asks of its streams.
- `bounded.rs` — `read_bounded`, a read that refuses a stream over a limit.
- `terminal.rs`, `terminal/stderr.rs` — `TerminalState`, capabilities probed at start (isatty, colour, hyperlinks, mode) and installed by the frontend, plus `TerminalState::record` and `TerminalState::scheme` (`TERMINAL_FIELDS`) owning the `TERMINAL` host record, which says which standard streams are terminals and what a program may write to this one; `ControllingTerminal`, the terminal opened by name for the lease; `stdin_is_terminal`, the one stdin probe; `cmd_error` and `shell_warning`, stderr lines below the renderer ([[map/core/diagnostics|diagnostics]]).
- `ansi.rs` — escape constants, OSC builders (which strip hidden characters from a payload), and scanners (`escape_seq_len`, `strip`, `visible`); `terminal` gates emission.
- `io.rs` — facade; `io::failure` classifies an `io::Error` into an `IoCause` directly (no `own` dependency).

## Caps

- `SINK_BUFFER_CAP` — 16 MiB, the retention of `new_buffer` (`sink.rs`).
- `AUDIT_BUFFER_CAP` — 1 MiB per stream, the audit tee's retention (`shell/exec/capture.rs`; [[map/core/exec|exec]]).
