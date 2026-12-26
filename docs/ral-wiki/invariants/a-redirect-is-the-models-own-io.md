# A redirect is the model's own I/O

**Host builtins do their file I/O below the redirect frame and surface one observation per logical operation, so a redirect observation always means model-written ral.**

## Why

- The redirect frame cannot tell the model's `< foo.rs` from a helper's internal read: both install a read frame. A helper written in ral that read files by redirect would surface one effect per file, with no honest way to suppress it.
- The resolution is where code lives, not a flag: bulk and atomic I/O is a Rust builtin that reads through the grant-checked walk, never the frame, and builds its own single observation. No suppression mechanism exists.
- A `quiet` marker would leak silently wherever a helper forgot it, and detecting library frames cannot tell the model's own `each { … < f }` from a helper's.
- Every `<`, `>` and exec the rail shows is therefore something the model wrote.

## Where

- `view-text` and `view-hash` read the whole file and raise one `Observed::Read` (`surface_read`, `exarch/src/shell_eval/builtins.rs`).
- `grep-files` and `grep-hidden` walk many files and raise one `Observed::Grep` for the search.
- `edit-hash` and `edit-replace` read silently and write through `Shell::atomic_rewrite` (`core/src/shell/exec/redirect.rs`), which observes nothing; the editor surfaces the one `Change` it computed.
- `open_targets` in `core/src/shell/exec/redirect.rs` is the only place redirects open and observe a read or write.
- `disallowed-methods` in `clippy.toml` bans `std::fs` opens, reads and writes outside the redirect sites, `ral_core::own` and typed sites ([[decisions/261022_typed-sites|typed-sites]]).
- The prelude half is a review rule: no test fails if a ral helper in `exarch/data/agent.ral` uses a redirect.

## See also

[[invariants/core-names-the-operation-exarch-its-appearance|core-names-the-operation-exarch-its-appearance]], [[design/hash-addressed-editing|hash-addressed-editing]], [[map/exarch/builtins|builtins]].
