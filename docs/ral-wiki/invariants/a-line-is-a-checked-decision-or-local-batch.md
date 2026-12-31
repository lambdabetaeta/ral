# A line is a checked decision or a local batch

**The log accepts a line only if it is a decision that keeps the exarchate's laws against the state before it, or one agent's rows, whose types cannot spell a decision's effects.**

## Why

- Whatever crosses agents, changes a life, fires a schedule, stages a seed or reopens a session is a `Decision`; `closed` names the proper open descendants, children before their parents.
- A birth is one decision whose kind (helper, `/new` or `/branch`) fixes the child's lineage and what it carries, so no line can state one that contradicts it. The child's head row and the forest take their lineage from it.
- `LocalRow` has no inheritance, import, clear or session boundary. A local withdrawal names only human, surface and wakeup posts, and only a root books a provider reset.
- One `Line::apply` serves the live append, the scan and recovery's draft, and `Line::project` is a function of the line alone.
- **Builders hold policy, `apply` holds laws.** A builder on `PreState` chooses what a decision does; `Line::apply` refuses only what would break a fold or a reader, and does not re-make the choice. A scan applies the same `apply` to every old line, so recomputing a choice there would make older logs unreadable once the choice changed.
- Taken on trust, each named post being pending: what a clear or rebind withdraws; which pending posts an opening imports and which it discards, its `interrupted`, and whether it was due at all; whether a due fire posts a wakeup, and its origin.
- Checked: `closed` is the whole open subtree; a close names each pending post once, as `taken` or `withdrawn`, and an opening as `imported`, `discarded` or `reserved`, so no post vanishes without a row; a reply owed is paid to the parent, so a clear does not withdraw the parent's request; a booking is current and its successor later; an opening's seed and note; a settlement is of the open job, stopped just if it was stopping; a window's action number is above its last. An opening's turn is a transcript law, checked by the context.
- A line is applied, encoded and checked against the context before it is written, so a refusal changes neither file nor folds.
- Only `exarchate` operations and recovery write control rows: an `Emitter` writes transcript rows and `SideRow`s.

## Where

- `Line::{apply, project}`, `Decision` and `LineEffect` (`exarch/src/record/decision.rs`); `PreState`'s builders, `opening_mail` and `opens` (`exarch/src/record/decision/build.rs`); `LocalRow` (`exarch/src/record.rs`); `Log::append`, `Replay::accept` and `Draft::push` (`exarch/src/record/log.rs`); `Emitter::{transcribe, commit, emit}` (`exarch/src/exarchate/emitter.rs`); `Guard::append` (`exarch/src/exarchate/state.rs`), where a live refusal cuts the roots the line names.
- Tests: `every_field_that_restates_the_pre_state_is_checked_and_nothing_is_written`, `a_line_the_state_forbids_is_refused_and_nothing_is_written`, `a_decision_line_has_one_physical_order_and_its_presentation_no_authority`, `a_refusal_after_encoding_leaves_the_context_ledger_and_file_unchanged`, `a_line_that_chose_otherwise_than_today_is_accepted_and_read_back`, and for the choices themselves `what_an_opening_makes_of_each_pending_post_and_job` and `what_an_epoch_a_payment_or_a_close_leaves_of_mail_and_bookings` (`exarch/src/record/log/tests.rs`); `a_refused_line_names_the_path_and_the_rule` (`exarch/src/record/log/raw/tests.rs`), for what a local row cannot spell; `a_refused_control_does_not_touch_the_file_or_the_fold_and_cuts_only_its_tree` (`exarch/src/exarchate/emitter/tests.rs`).

## See also

[[replaying-the-log-rebuilds-the-live-state]], [[a-commit-is-published-under-its-append]], [[one-lock-surrounds-the-exarchate]], [[internals/session-record|session-record]].
