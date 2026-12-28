# A returning agent returns only its reply

**A returning agent's value is the argument of its `reply`, never prose scraped from a step; a finish without a reply is re-nudged up to a budget, then fails.**

## Why

- Prose is positional: the value would be whatever the last tool-free step said. A short sign-off after a final tool call would replace the report that preceded it.
- Concatenating all prose returns scratch narration; taking the last contiguous run still loses a report separated from the sign-off by a tool call. Only an explicit argument is the value the agent constructed.
- Forcing `tool_choice` is rejected: a call forced mid-confusion corrupts the payload. Insisting within the repair budget and then failing honestly does not.
- Every returning agent owes it: a helper, and the headless root in both output formats. An interactive root converses and returns nothing, even if it was started with a prompt file: it is neither nudged nor failed, and its log records no status.

## Where

- `Dispatch::agent_reply` stages the value on `Body::reply` and refuses a root that owes none; `Agent::answer` takes it after the batch's results are appended, and drops it if the exchange was cancelled (`exarch/src/agent/enquiry/agents.rs`, `exarch/src/agent/exchange.rs`).
- `Nudges::on_complete` re-nudges with `REPLY_MESSAGE` while `facts.must_reply` (`View::owes`, `exarch/src/bus/live_agent.rs`: a helper to its parent, a returning root to its launch) and the repair `BUDGET` remains; past it `agent_outcome` maps the finish to `Cause::NoReply` (`exarch/src/agent/nudge.rs`, `exarch/src/agent/main_loop.rs`).
- Owed helpers and armed schedules hold the job open, and the nudge with it. A running worker does not hold the job, so it holds a nudge back only where no reply is owed (`Facts::quiet`).
- The headless root returns: `returns: headless` in `exarch/src/launch.rs`.
- Tests: `no_reply_finish_re_nudges_up_to_budget_then_fails` (`exarch/src/agent/nudge/tests.rs`); `a_headless_root_that_never_replies_fails_with_a_null_result` (`exarch/src/headless/tests/host.rs`).

## See also

[[design/agents|agents]], [[internals/agent-lifecycle|agent-lifecycle]], [[invariants/the-shell-is-the-only-tool|the-shell-is-the-only-tool]].
