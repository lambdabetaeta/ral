---
verified_at_commit: 4ed1aba61e8438a1e44efe6efa0a4225cb82e89c
verified_at_date: 2026-12-21
anchors: [RunLock, ValidatedTree, recover::scan, admit_resume, Scratch::resumed, reconcile, Host::resume, retained_helpers, SeedKind, AssembledRun::activate, Headless::run]
---

# Resume

**Resume validates a run without changing it, reconciles the surviving decisions, and restores open lives without replaying work.** Storage and certification are in [[internals/session-record|session record]]; threads and engines are in [[internals/agent-lifecycle|agent lifecycle]].

## Select and admit

- A target names a managed run or its `record.jsonl`. Without a target, discovery visits the current project's candidates newest first, skipping unpublished, locked, non-resumable and all-closed runs. Damage, I/O failure and admission refusal stop the search rather than selecting an older run.
- With the existing run lock held, scan the measured extent on the handle that will become the writer. The scan accepts each line against its pre-state and folds the forest, control state, open contexts, usage and last live activity without buffering the log. Only a final unterminated fragment or a final syntax or sum failure after the founding line is a tear. Foreign shape or records, damage inside the prefix, a refused decision and short reads are errors, not tears.
- An admissible run was founded locally with harness tools and has an open human root. Admission checks open names, recorded grants and model selections, parses surviving schedules, and checks the scratch binding. One bounded read obtains the [[internals/context-fold|interrupted-call evidence]] used by both reconciliation passes. The dry run accepts the proposed decisions and establishes seed eligibility before provider setup or scratch mutation. Headless requires exactly one open root and a nonblank prompt or an eligible `--continue` ([[invariants/resume-admission-is-read-only|read-only admission]]).

## Prepare and certify

- After provider selection, local scratch is replaced at the same path by renaming the old directory away, not by emptying it. The run lock is held through scratch retirement. A lock is not evidence that prior host processes died: a surviving descriptor still reaches the retired object, while reopening the path reaches the new directory.
- Under the current invocation's recipe and recorded narrowings, prepare fresh engines and park the open agents' threads, parents first. Human roots take the launch provider; helpers try their recorded selection and fall back to the launch provider if necessary. Preparation can replace scratch, but a refusal here does not change the record or archive.
- Recheck the file length, archive a torn suffix by byte offset and then truncate the same held file. An existing artifact is reused only on byte equality. Sync the archive and run directories before truncation; on Windows, where directory sync is a no-op, namespace ordering across power loss is best-effort. Certify the surviving prefix before reconciliation and the reconciled prefix before staging ([[invariants/the-record-only-grows|the record only grows]]).

## Reconcile obligations, not execution

- Walk open lives child before parent. Remove provider-reset bookings and their pending wakeups if disallowed, settle outstanding call debt, then coalesce each due booking into at most one pending wakeup. A one-shot is consumed; a recurring booking advances past the sampled recovery time. A stopped reconciliation leaves whole decisions for a later attempt to fold.
- A matching staged seed is reserved by kind and exact text on its target root. An abandoned prompt is human input; a stale continuation is withdrawn and does not by itself mark the root interrupted. Recovery classifies interruption before settling or importing: an open job, an already interrupted life, or unreserved human, agent, report or abandoned prompt input suffices. Wakeups, commands and surfaces alone do not.
- An opening decision, when owed, settles the open job, fails a helper's unpaid request with `Restarted` and posts that report to the parent on the same line. The parent can therefore import it and become interrupted. An opening imports pending user, agent, report and eligible wakeup text in post order into one transcript turn, preserving human prefaces; it withdraws stale commands, surfaces and continuations. An import removes those post IDs without opening a job or taking a request to answer. The resulting life is `Idle` or `Interrupted`.
- Record changes of model or system prompt separately from opening; neither constitutes activity. Reconciliation retires obligations as it records their settlement, so repeating it with the same effective inputs does not duplicate payments, imports or missed fires. The resume notice distinguishes recovered facts from lost shell bindings, working directory, workers and pins.

## Stage and activate

- Assemble open lives parent first. A closed direct helper from an open parent's current epoch retains readable status, not a thread, engine, `Born` or name reservation. Both kinds are placed in the nursery in birth order, so a later namesake shadows an earlier one.
- Stage a supplied prompt for the first open root, or `--continue` for prospectively interrupted roots only. Reuse matching reserved post IDs; all new seeds go on one line certified before activation, with no line when there are no new seeds. Fresh CLI prompts use the same staging path, not a frontend resubmission. Imports alone start no exchange; live input, including a later timer event, can start one ([[invariants/restart-is-not-input|restart is not input]]).
- Restore armed timers, attach the first human root first and publish all births before handing off the parked owners in descending ID order. A staged seed lends ahead of rung timers and records a human-voiced prompt for real text or a harness-voiced prompt for `--continue`. A launch failure distinguishes not staged, written but uncertain, and certified but not activated; neither of the latter invites automatic resend.
- Taking a root seed licenses a root status, not a report to a parent. Headless follows the exact staged post ID: observe its root's `Taken`, then that root's first subsequent `Status`, then certification through its line. Withdrawal, root death or lost feed can end the wait; a nonterminal fault and any helper status cannot. At death, an uncertified status is not a reply.

## Crash evidence

- The Unix subprocess harness rendezvouses over a dedicated test channel and compares recovery after real signal delivery and after a forced process death at selected cuts. To simulate power loss, the driver uses a test-only sidecar of captured certified cursors to drop or tear uncertified suffixes on copies. Production recovery reads neither a sidecar nor a record of previous syncs; it validates and certifies the bytes that survived.

## See also

[[design/agents|agents]], [[internals/cancellation|cancellation]], [[related/pi-durable|pi-durable]], [[map/exarch/frontend|frontend]].
