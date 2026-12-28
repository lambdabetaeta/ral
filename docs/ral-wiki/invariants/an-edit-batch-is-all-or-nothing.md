# An edit batch is all or nothing

**`edit-hash` resolves every witness against one read before writing, and writes nothing unless each names exactly one line and no two name the same line.**

## Why

- Resolution precedes mutation, so no edit can invalidate another's witness, adjacent lines included. A region is read once and rewritten in one pass.
- A stale, ambiguous or colliding record leaves the file byte-identical, so a half-applied edit never exists for the model to repair.
- The write is a single atomic publish, so a reader never sees a partial file.
- It lands only on the text that was read. Just before the rename the file is read again, and if it changed or went the edit is refused, to be worked out afresh. No lock is put on the file, so a program that has it open hinders nothing. In one process edits take turns from that look to the rename, so of two made at once from one text one is refused; another process, or a `>`, can still write in the instant between.

## Where

- `builtin_edit_hash` in `exarch/src/shell_eval/builtins/edit.rs`: it builds the witnesses of the snapshot it read, resolves each record to one index (absent and ambiguous hashes fail), rejects two records on one index, and only then rebuilds the text and calls `Shell::atomic_rewrite`.
- Tests in `exarch/src/shell_eval/tests.rs`: `edit_batch_is_atomic_and_non_interfering` (a stale hash writes nothing; a clean adjacent batch applies in one pass). In `exarch/src/shell_eval/builtins/tests.rs`: `edit_hash_refuses_a_stale_or_repeated_target_before_writing`.

## See also

[[design/hash-addressed-editing|hash-addressed-editing]], [[map/exarch/builtins|builtins]].
