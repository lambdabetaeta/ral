# A text lives as long as a block or an error of it

**The session's source registry forgets a text only when no block and no error holds it and no machine is running.**

## Why

A span names its text by number, so a running program needs the registry to keep it.
What outlives a run, a block or an error, holds the text itself.
A registry that kept every text would grow, and every helper's image with it, at each call.

## Where

- `Toplevel::holding` (`core/src/ir.rs`) gives the text to the node of every block and recursive group once it is checked, and `load_module` to a module's `top`; a `Passage` gives it to an error (`core/src/source.rs`).
- `SourceDb::sweep`, which `run_under` calls when `machine_depth` is zero (`core/src/shell/run.rs`). All clones of a registry share one hold on a text, so its count is not raised by a worker's clone.
- A decoded block holds no text, so a helper keeps every text its image sent (`inherited`).
- Pinned by `a_text_lives_as_long_as_its_code_or_an_error_in_it`, `a_text_goes_once_its_last_block_does`, `a_running_worker_pins_no_text_for_the_session`, `a_nested_run_leaves_the_outer_its_text` (`core/src/shell/run/tests.rs`), `a_childs_inherited_block_still_shows_where_it_failed` (`core/src/marshal/tests/session.rs`) and `an_image_whose_ids_do_not_ascend_is_refused` (`core/src/source.rs`).

## See also

[[map/core/diagnostics|diagnostics]], [[invariants/a-closure-keeps-only-what-it-mentions|a-closure-keeps-only-what-it-mentions]], [[internals/a-run-end-to-end|a-run-end-to-end]].
