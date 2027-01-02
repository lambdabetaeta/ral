# A report accompanies the debt it settles

**A helper payment, self-close, person's dismissal, recovery opening or recovery close posts exactly one parent report on its own line if and only if the helper owes a reply or gives one.**

## Why

- A helper owes while answering a taken request of its parent, its task or a private post, or while one is pending. A status clears the taken obligation, not an unread request. A reply that nobody is owed, a second one or one to a person, is told to the parent too, for the parent may await it.
- The builders take the report's text and keep it exactly when the parent hears of it (`PreState::hearer`), so no writer decides a debt. A close holds the failure and the report as one field, so neither can be written without the other.
- A prefix cannot split a payment from its notice, nor either from the settlement or the reply's row that they go with. A join does not erase a queued report; a dismissal by an agent and superseding epoch decisions create none, since the parent acts itself. A script that waited for the helper takes the report in place of its agent (`Actor::settled`). A clear pays nothing, so it neither runs under a taken parent request nor withdraws a pending one.
- A status is never cleared, and a helper is born owing its task, so one that owes nothing has a recorded status.

## Where

- `Mail::{owes, pay, close, reopen}` (`exarch/src/record/mail.rs`); `Decision::{Pay, Close, Dismiss, Open}`, the one check in `LineEffect::report` (`exarch/src/record/decision.rs`) and their builders on `PreState` (`exarch/src/record/decision/build.rs`); `closing` (`exarch/src/record/recover.rs`); `Guard::pay` (`exarch/src/exarchate/mailbox/decision.rs`) and `arrival::admit` (`exarch/src/agent/arrival.rs`).
- Tests: `a_helper_pays_its_parent_in_the_same_line_and_syncs_once` and `a_stopped_helpers_settlement_and_report_are_one_line` and `one_report_answers_every_parent_post_taken_up` (`exarch/src/exarchate/mailbox/tests/reports.rs`), `a_queued_report_survives_its_join_and_shares_the_payment_line` (`exarch/src/agent/main_loop/tests/lifecycle.rs`), `every_prefix_of_the_recovery_batch_converges` (`exarch/src/exarchate/agent_log/tests/repeat.rs`), for a reopened and a lost helper, `a_lost_helper_without_a_debt_leaves_no_word_and_stays_readable` (`exarch/src/host/tests/resume.rs`).

## See also

[[a-line-is-a-checked-decision-or-local-batch]], [[every-open-helper-belongs-to-its-parents-current-epoch]], [[restart-is-not-input]].
