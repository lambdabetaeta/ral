# A post answers only a request that its author had taken

**A post answers the request that its author's own turn has in hand as it is made, if it tags the parent, and no other.**

## Why

- The post holds the line of that request. One that waits unread has another line, so a post made before it was read cannot settle it.
- What a worker posts answers nothing: it runs beside the turn, which may take up another request meanwhile.
- It stands in place of "ended without a reply" and of nothing else. It is read once, right after each attempt, and that reading quiets the nudge and pays at the end of the job; a refusal of the provider, a panic, a Stop, a close and a restart are told as what they are.
- A board that cannot be read has no answer, and the nudge then asks for a `` `reply ``, which needs no board.

## Where

- `Mail::answering` (`exarch/src/record/mail.rs`), `Posting::answers` (`exarch/src/record/posting.rs`), `Agent::answered` and `carry` (`exarch/src/agent/main_loop.rs`), `Outcome::Answered` (`exarch/src/agent/outcome.rs`), `AgentMailbox::reply` (`exarch/src/exarchate/mailbox/decision.rs`).
- Tests: `a_post_answers_the_request_that_its_authors_own_turn_had_taken` (`exarch/src/exarchate/mailbox/tests/posts.rs`), `what_comes_between_a_replys_post_and_its_line_may_leave_a_mere_post` (`exarch/src/exarchate/mailbox/tests/reports.rs`), `a_post_to_the_parent_quiets_the_nudge_and_pays_unless_the_job_failed` (`exarch/src/agent/main_loop/tests.rs`).

## See also

[[a-returning-agent-returns-only-its-reply]], [[a-report-accompanies-the-debt-it-settles]], [[decisions/261230_a-board-for-what-agents-say|a-board-for-what-agents-say]].
