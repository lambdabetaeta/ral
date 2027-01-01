# A redirect replaces a file only if all ended well

**A `>` onto a regular file or an absent name is staged beside its target, and lands only if the redirected body returns, every other stage of a pipeline that it ends does too, and no stop is then in force; a failure, stop or panic leaves the target as it was.**

- A `>` is decided by the whole that asked for it. If it is the last act of a pipeline's stage, so that all left on the stage's stack is `seq (return V)` and `dir` to put back (`Stack::left`; a `within`, `grant` or arm leaves nothing there), the stage's ending is all there is to say, and the pipeline judges that; a pipeline that is itself a stage's last act leaves its files to the outer one. Else the program itself goes on, and the file lands at once. So `a | b > f` is `!{ a | b } > f`, with no mark in the syntax, the IR or the types.
- `redirect::settle` ends the writes that `redirect::open` returned, on a value or a break (failure, stop or exit); on a panic they are dropped unobserved. The last act of a stage leaves its staged writes in the stage's `StageObservation`, each with the site, principal and directory of its opening, where its record is stamped and a failure to land is placed; `CollectState::fold` ends in the same `settle` as a lone command.
- `settle` polls the current scope before the writes land, and on a stop drops them and raises it: a program that a stop's signal cut short may still exit with 0, and its body then returns. Under a cleanup the current scope is the shield, so the cleanup's own writes land.
- A host's edit of a file (`Shell::atomic_rewrite`) is the same staged write, and ends in the same `settle`.
- `open_write_target` stages a `WriteMode::Write` onto a file or an absent name in a sibling of its target; `PendingWrite::settle` renames it over the target, or drops it. A staged write that is dropped unlinks its sibling.
- **The exception:** `>>` and `>~`, and a `>` onto anything that is not a regular file (a terminal, a FIFO) or onto the discard device, stream: their bytes land as written and cannot abort.

- **What `settle` cannot see** is a stop that is not on the scope yet. A key pressed on a terminal that ral has lent is heard through the group's reports ([[internals/cancellation|cancellation]]), so a program that traps it and exits with 0 at once may replace the file before the stop is known; a lone command that does so has succeeded, by design.

## Why

A redirect is the one place a command's output replaces a file's content. A rename, only after all has ended well, means a reader of the target sees the old content or the whole new content, and a command that fails midway never leaves a truncated file behind. A pipeline's stages end apart, so a stage cannot know that all went well: `a | sort > f` with a failed `a` would replace `f` by what little came.

## Where

- `with_redirects`, `open`, `settle`, `open_write_target` and `PendingWrite` in `core/src/shell/exec/redirect.rs`; `Stack::left` in `core/src/shell/evaluator/machine.rs`; `CollectState::fold` in `core/src/shell/exec/pipeline/collect.rs`; `StagedWrite::{replace, drop}` in `core/src/path/handle/object/write.rs`.
- Pinned by the corpus programs `tests/run/unix/redirect-bindings.ral` and `tests/run/unix/pipeline-replace.ral`, `a_staged_write_lands_under_the_held_directory` (`core/src/path/handle/tests/unix.rs`) and, on Windows, `a_dropped_or_failed_staged_write_leaves_no_sibling` (`tests/windows.rs`).

## See also

[[invariants/a-redirect-is-the-models-own-io|a-redirect-is-the-models-own-io]], [[decisions/260930_redirects-are-bindings|redirects-are-bindings]], [[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]].
