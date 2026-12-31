# A returning agent returns only its reply

**A returning agent's value is the argument of its `reply`, or a post by which it answered its parent, never prose scraped from a step; a finish without either is re-nudged up to a budget, then fails.**

## Why

- Prose is positional: the value would be whatever the last tool-free step said. A short sign-off after a final tool call would replace the report that preceded it.
- Concatenating all prose returns scratch narration; taking the last contiguous run still loses a report separated from the sign-off by a tool call. Only an explicit argument is the value the agent constructed.
- Forcing `tool_choice` is rejected: a call forced mid-confusion corrupts the payload. Insisting within the repair budget and then failing honestly does not.
- Every returning agent owes it: a helper, and the headless root in both output formats. An interactive root converses and returns nothing, even if it was started with a prompt file: it is neither nudged nor failed, and its log records no status.

## Where

- `AgentMailbox::reply` puts the reply on the board, judges again and pays under one lock, certified, and refuses a root that owes nothing, a stopping job and a parent's unread request (`exarch/src/exarchate/mailbox/decision.rs`); `Dispatch::agent_reply` calls it as the script says it, and `Agent::answer` ends the exchange after the batch (`exarch/src/agent/enquiry/agents.rs`, `exarch/src/agent/exchange.rs`). Tests: `a_stop_after_a_reply_in_the_same_batch_leaves_it_replied` (`exarch/src/agent/exchange/tests.rs`), `a_reply_is_refused_once_the_parent_asks_again_or_the_job_is_stopped` (`exarch/src/exarchate/mailbox/tests/reports.rs`).
- `Nudges::on_complete` re-nudges with `REPLY_MESSAGE` while `facts.must_reply` (`View::owes`, `exarch/src/exarchate/live_agent.rs`: a helper to its parent, a returning root to its launch) and the repair `BUDGET` remains; past it the settlement is `Cause::NoReply`. A post that answers makes the outcome `Outcome::Answered`, which owes nothing ([[a-post-answers-only-a-request-its-author-had-taken]]) (`exarch/src/agent/nudge.rs`, `exarch/src/agent/main_loop.rs`).
- Owed helpers and armed schedules hold the job open, and the nudge with it. A running worker does not hold the job, so it holds a nudge back only where no reply is owed (`Facts::quiet`).
- The headless root returns: `returns: headless` in `exarch/src/launch.rs`.
- Tests: `no_reply_finish_re_nudges_up_to_budget_then_fails` (`exarch/src/agent/nudge/tests.rs`); `a_headless_root_that_never_replies_fails_with_a_null_result` (`exarch/src/headless/tests/host.rs`).

## See also

[[design/agents|agents]], [[internals/agent-lifecycle|agent-lifecycle]], [[invariants/the-shell-is-the-only-tool|the-shell-is-the-only-tool]].
