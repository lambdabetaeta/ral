# An edit names a line by a stateless witness

**An agent edits a line by naming a stateless witness, the digest of what was read around it: the smallest window of neighbours that makes it unique, or the whole file where none does. A batch commits only if every witness resolves to exactly one live line.**

The model copies the witness out of a read and never constructs it. An edit is a batch of `[hash: …, line: …]` records, each naming one line and the text that replaces it. This is the scheme `--edit hash` teaches; `--edit replace` teaches `edit-replace path from to` instead. Only the prompt section switches: both editors are registered either way.

## The witness

- A line's digest is `h` followed by six hex characters of the Blake3 hash of the line with trailing whitespace stripped.
- A line's witness is the digest of the window's radius, the line's offset within the window (clamped at the file's ends) and the digests of the window's lines in order.
- **The window starts at ±5 and grows only where a line repeats.** The floor means an edit anywhere within five lines invalidates the witness and forces a re-read. A line whose ±5 window occurs elsewhere widens to ±6, ±7, … until it differs, so a distinctive line stays locally addressed and only a repeated region pays for wider context.
- A line that no window of ±64 tells apart, deep inside a long passage that the file repeats, takes the digest of its index and of every line of the file instead. Any change to the file stales it, so the edit fails and asks for a re-read.
- **No line number rides in the witness.** A witness goes stale on a local change to the line or its window, not on every insertion elsewhere.
- The leading `h` keeps the token un-numeric. A bare all-digit argument elaborates to an integer before the checker runs and would never equal the recomputed string ([[decisions/260824_a-numeral-denotes-its-number|a-numeral-denotes-its-number]]).
- Windows are found by partition refinement, as in DFA minimisation: group lines by their ±5 window, then split only the still-colliding classes by one more line each side. Each line is hashed once; total work is bounded by the collision classes.
- The only residual ambiguity is a 24-bit accidental collision. The witness is a stale-edit check, not an authority boundary: authority is the [[design/grant|grant]].

## The surface

All editing tools are path-based: each takes a path and reads the whole on-disk file in Rust through the grant-checked read, and computes witnesses with the same function.

- `view-hash PATH START END` shows `[START, END)` as records `[line, hash, text]`, so one read serves the eye and a script.
- `view-hash-around PATH LINE PEEK` is a ral helper over it.
- `edit-hash PATH EDITS` applies a batch. A deletion is an empty replacement; a replacement carrying newlines splits the line.
- `grep-files PATTERN PATH` and `grep-hidden PATTERN PATH` return `[file, line, text]` with no witness: search finds *where*, and `view-hash-around` over a hit turns a location into a handle. `grep-hidden` also walks hidden and gitignored entries except `.git`.
- **A witness is valid only for the bytes it was computed over.** Because every tool reads the whole file through the same read, the hash a view shows is always a valid handle for the `edit-hash` that follows. A function taking a slice or a stream could hash bytes no edit resolves against.
- **Each tool is one logical surface.** `view-hash` raises one read, `edit-hash` one change; the reads sink below the redirect frame ([[invariants/a-redirect-is-the-models-own-io|a-redirect-is-the-models-own-io]]). An `edit-hash` written as a `< file > file` filter would surface three effects for one edit and lose the path its diff is labelled by.
- **The diff is cut at the edit.** The editor holds both texts, so it diffs them there and only the hunks cross the surface and the record ([[decisions/261006_a-file-change-is-one-fact|a-file-change-is-one-fact]]). A committed `>` never holds both sides and is diffed from bounded snapshots instead.
- Line endings are preserved: a file that is wholly CRLF is rewritten as CRLF, and an edit rewrites no line it did not name.

## The batch

- **Every witness resolves against one read before anything is written.** No edit can invalidate another's witness, adjacent lines included, so a region is read once and rewritten in one pass without re-reading ([[invariants/an-edit-batch-is-all-or-nothing|an-edit-batch-is-all-or-nothing]]).
- A witness that matches no line fails with an instruction to re-read. One that matches several, or two records naming the same line, fails naming the lines.
- Separate `edit-hash` calls need a fresh read: editing a line shifts its neighbours' witnesses.
- The check is stateless. Every witness is recomputed from the file's live bytes at edit time; there is no table of anchors to keep in step.

## Where it comes from

The witness is a synthesis of ordinary parts: git's shortest unique hash prefix, patience diff's use of lines that occur exactly once as anchors, and partition refinement. Other anchor-based harnesses are compared in [[related/anchor-edit-harnesses|anchor-edit-harnesses]].

## See also

[[map/exarch/builtins|builtins]], [[map/exarch/shell-eval|shell-eval]], [[design/exarch-architecture|exarch-architecture]].
