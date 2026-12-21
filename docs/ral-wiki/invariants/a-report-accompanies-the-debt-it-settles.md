# A report accompanies the debt it settles

**A helper payment, self-close or recovery opening posts exactly one parent report on its own line if and only if the helper owes a reply.**

## Why

- A helper owes while answering a taken parent request or while parent mail is pending. A status clears the taken obligation, not an unread request.
- A prefix cannot split a payment from its notice. A join does not erase a queued report; dismissal and superseding epoch decisions do not create reports.

## Where

- `Mail::{owes, step}` (`exarch/src/record/mail.rs`), `Decision::{Pay, Close, Open}` and `owed_report` (`exarch/src/record/decision.rs`); `AgentAddress::deliver_report` (`exarch/src/bus/mailbox/decision.rs`) and `arrival::admit` (`exarch/src/agent/arrival.rs`).
- Tests: `a_helper_pays_its_parent_in_the_same_line_and_syncs_once` (`exarch/src/bus/mailbox/tests/reports.rs`), `a_queued_report_survives_its_join_and_shares_the_payment_line` (`exarch/src/agent/attend/tests/lifecycle.rs`), `recovery_pays_a_helper_once_and_imports_its_report_in_the_parent` (`exarch/src/record/session/tests/acceptance.rs`).

## See also

[[a-line-is-what-its-decision-writes]], [[every-open-helper-belongs-to-its-parents-current-epoch]], [[restart-is-not-input]].
