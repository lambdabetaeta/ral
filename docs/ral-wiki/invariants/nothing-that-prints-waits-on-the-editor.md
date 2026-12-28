# Nothing that prints waits on the editor for good

**While a line is edited, a thread that prints waits for the editor at most a bounded time at each text, and the thread that edits never.**

## Why

- The editing thread stands still in places: for the second key of a sequence, and in a hook or a completion it runs.
- That hook may itself wait for the worker that prints, or print. A printer that waited for the editor would then wait for ever, and so would the shell.
- An unbounded queue would let a worker that prints faster than the terminal fill the memory, so a writer is slowed down.

## Where

- `AbovePromptPrinter::print` and `AbovePromptPrinter::reading` (`ral/src/repl/above_prompt.rs`): every text printed during a read goes through them. One thread alone calls rustyline's printer. `RalHelper::complete` (`ral/src/repl/complete.rs`) gives rustyline one text at most, so it never asks, lists or pages.
- Pinned by `the_reading_thread_is_never_held` and `a_full_queue_holds_every_worker_and_frees_it` (`above_prompt.rs`), and by `a_tab_holds_up_neither_a_worker_nor_ctrl_c` and `a_printing_buffer_change_hook_loses_no_key` (`ral/tests/integration/cli/prompt/above.rs`).

## See also

[[map/repl/loop|loop]], [[map/repl/frontend|frontend]], [[invariants/only-a-keybinding-holds-the-terminal|only-a-keybinding-holds-the-terminal]].
