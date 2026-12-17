---
generated_at_commit: f0f06629
generated_at_date: 2026-12-17
covers_paths: [core/src/io/, core/src/io.rs]
---

# Map: core / io

**`io/` carries a run's bytes and the terminal's capabilities: sinks, sources, edges, frames and the terminal; this page points at its files.** The foreground authority over the terminal is a lease in `process/terminal/` ([[map/core/process|process]], [[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]]); `io` only reads whether the permit withholds a source.

## Files

- `state.rs` — `Io`, a shell's three streams, and `IoPatch`, the swap a redirect or capture applies ([[map/core/shell-state|shell-state]]). `streams.rs` — `Streams<T>`, one `T` per output stream.
- `source.rs` — `Source`, a stage's byte input: `Terminal` (the inherited fd 0), `Empty` (immediate EOF, no fall-through to fd 0) and `Reader` (a pipe or file, polled under a scope). `Source::reader` hands out a duplicate and never takes the source; `Source::offered` replaces a withheld `Terminal` with `Empty`.
- `sink.rs` — `Sink`, byte output and destination identity (stdout, stderr, file, `ByteBuffer`, tee, watch line surface, a stage's pipe edge); `ByteBuffer` keeps a capped prefix plus the total, and `Retained` is whole iff they agree ([[design/capture|capture]]); on the wire it is that prefix in base64 and the total ([[map/core/transport|transport]]).
- `edge.rs` — `Edge`, one interior pipeline edge's fate, shared by its writer and the collector ([[decisions/260905_the-cut-is-at-the-write|the-cut-is-at-the-write]]).
- `child.rs` — `Connection`, which binds shell streams to a child's descriptors and owns its output drains; `Drains::join_under` waits, `Drains::hand_off` cuts every drain ([[internals/pipeline-execution|pipeline-execution]]).
- `poll.rs` — `poll_slice`, the one sliced wait: every blocked read or write re-reads its scope each `POLL_SLICE` ([[internals/cancellation|cancellation]]); on Windows `interrupt` and `aborted` stand in for fd polling.
- `regime.rs` — `RunIo` and `RunStdin`, what a run asks of its streams.
- `bounded.rs` — `read_bounded`, a read that refuses a stream over a limit.
- `frame.rs` — length-prefixed JSON frames for the engine wire ([[map/core/transport|transport]]).
- `terminal.rs`, `terminal/stderr.rs` — `TerminalState`, capabilities probed once at start (isatty, colour, hyperlinks, mode) and seated by each frontend, plus `TerminalState::record` and `TerminalState::scheme` (`TERMINAL_FIELDS`) owning the 18-field `TERMINAL` host record; `stdin_is_terminal`, the one stdin probe; `cmd_error` and `shell_warning`, stderr lines below the renderer ([[map/core/diagnostics|diagnostics]]).
- `ansi.rs` — escape vocabulary only; whether a sequence may be emitted is `terminal`'s decision. Its OSC builders strip control characters from their payloads.
- `io.rs` — facade; `io::failure` classifies an `io::Error` into an `IoCause`.

## Caps

- `SINK_BUFFER_CAP` — 16 MiB, the retention of `new_buffer` (`sink.rs`).
- `AUDIT_BUFFER_CAP` — 1 MiB per stream, the audit tee's retention (`shell/exec/capture.rs`; [[map/core/exec|exec]]).
- `MAX_FRAME_LEN` — 256 MiB, checked before a body is allocated. One `fuse` bounds both encode and decode, pinned by `the_fuse_is_the_same_at_both_ends` (`frame.rs`).
