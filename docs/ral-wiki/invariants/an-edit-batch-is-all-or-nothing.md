# An edit batch is all or nothing

**`edit-hash` resolves every witness against one read before writing, and writes nothing unless each names exactly one line and no two name the same line.**

## Why

- Resolution precedes mutation, so no edit can invalidate another's witness, adjacent lines included. A region is read once and rewritten in one pass.
- A stale, ambiguous or colliding record leaves the file byte-identical, so a half-applied edit never exists for the model to repair.
- The write is a single atomic publish, so a reader never sees a partial file.

## Where

- `builtin_edit_hash` in `exarch/src/shell_eval/builtins.rs`: it builds the witnesses of the snapshot it read, resolves each record to one index (absent and ambiguous hashes fail), rejects two records on one index, and only then rebuilds the text and calls `Shell::atomic_write`.
- Tests in `exarch/src/shell_eval/tests.rs`: `edit_batch_is_atomic_and_non_interfering` (a stale hash writes nothing; a clean adjacent batch applies in one pass) and `edit_batch_rejects_two_edits_naming_one_line`.

## See also

[[design/hash-addressed-editing|hash-addressed-editing]], [[map/exarch/builtins|builtins]].
