# Every open helper belongs to its parent's current epoch

**At every recorded prefix, every open helper has an open parent and was born in that parent's current epoch.**

## Why

- A close or epoch change closes exactly the open descendants it supersedes on the same line, descendants before ancestors. A `/new` or `/branch` birth starts its own human-root tree.
- A volatile cut of a root or the exarchate changes no durable epoch or closure, so it leaves the trees recoverable.
- A resume that closes a helper it cannot reopen closes its descendants on the same line.

## Where

- `Forest::subtree` (`exarch/src/record/forest.rs`), `Decision::{Birth, Close, Dismiss, Clear, Rebind}` (`exarch/src/record/decision.rs`), `closing` (`exarch/src/record/recover.rs`) and `Exarchate::exit_root` (`exarch/src/exarchate/state.rs`).
- Tests: `every_field_that_restates_the_pre_state_is_checked_and_nothing_is_written` (`exarch/src/record/log/tests.rs`), `a_newborn_is_closed_by_its_parents_close_clear_or_rebind` (`exarch/src/exarchate/mailbox/tests/acceptance.rs`), `a_clear_closes_descendants_and_preserves_human_input_and_later_commands` (`exarch/src/exarchate/mailbox/tests/queue.rs`), `a_poisoned_rebind_cuts_without_an_epoch_and_the_tree_resumes` (`exarch/src/agent/build/tests/resume.rs`), `a_lost_helpers_descendants_are_closed_and_never_booted` (same file).

## See also

[[a-line-is-a-checked-decision-or-local-batch]], [[a-writer-failure-cuts-the-exarchate]], [[internals/agent-lifecycle|agent-lifecycle]].
