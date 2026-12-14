# A redirect publishes only if its body returns

**A `>` onto a regular file or an absent name is staged beside its target and published only if the redirected body returns; a failure, stop or panic leaves the target as it was.**

- `with_redirects` ends an installed redirect in exactly one of three ways: it commits on `Ok`, aborts on a break (failure, stop or exit), and abandons on a panic, dropping the writes unobserved.
- `open_write_target` stages a `WriteMode::Write` onto a file or an absent name in a sibling of its target; `PendingWrite::settle` publishes it by rename on `Fate::Commit` and drops it on `Fate::Abort`. A staged write that is dropped unlinks its sibling.
- **The exception:** `>>` and `>~`, and a `>` onto anything that is not a regular file (a terminal, a FIFO) or onto the discard device, stream: their bytes land as written and cannot abort.

## Why

A redirect is the one place a command's output replaces a file's content. Publishing by rename, only after the body has returned, means a reader of the target sees the old content or the whole new content, and a command that fails midway never leaves a truncated file behind.

## Where

- `with_redirects`, `RedirectState::{commit, abort, abandon}`, `open_write_target`, `PendingWrite::settle` and `Fate` in `core/src/shell/exec/redirect.rs`; `StagedWrite::{publish, drop}` in `core/src/path/handle/object/write.rs`.
- Pinned in part by `a_staged_write_publishes_under_the_held_directory` (`core/src/path/handle/tests/unix.rs`) and, on Windows, `a_dropped_or_failed_staged_write_leaves_no_sibling` (`tests/windows.rs`). No test drives a failing body through a `>` onto an existing file.

## See also

[[invariants/a-redirect-is-the-models-own-io|a-redirect-is-the-models-own-io]], [[decisions/260930_redirects-are-bindings|redirects-are-bindings]], [[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]].
