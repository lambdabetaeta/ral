# A dismissed agent starts only by a post that may wake it

**Nothing starts a dismissed agent but a post of the person's, or one of its parent's where the person did not dismiss it and the parent is not dismissed itself.**

## Why

- Dismissal is the word that an agent is to do nothing at all: a wakeup, a report or a server's event that started it would take that back unasked.
- The person's dismissal is the person's word, which no agent may undo, also by dismissing it again.
- The waking post ends the dismissal in its own line, so no crash falls between the two.

## Where

- `PreState::may_wake` (`exarch/src/record/decision.rs`) is the one judge of an agent's post: the board asks it before it takes the post (`exarch/src/exarchate/mailbox/board.rs`), `PreState::post` as it names whom the line tells (`exarch/src/record/decision/build.rs`), and `Line::apply` refuses a line that says otherwise.
- `Mail::enqueue` alone ends a dismissal, and only by a person's or an agent's post (`exarch/src/record/mail.rs`). Until then `waiting` offers nothing, `first_booked` no wakeup and `is_engaged` is false (`exarch/src/exarchate/mailbox/queue.rs`, `exarch/src/exarchate/mailbox/next.rs`); a resume keeps it (`Mail::reopen`, `fire_due` in `exarch/src/record/recover.rs`).
- Tests: `a_post_wakes_whom_its_author_may_wake_as_its_line_is_written` and `a_dismissed_agent_stays_still_until_its_limit_ends_it` (`exarch/src/exarchate/mailbox/tests/dismissal.rs`), `a_dismissal_leaves_what_came_by_itself_and_ends_by_a_post_that_may_wake` (`exarch/src/record/log/tests.rs`), `a_dismissed_helper_is_resumed_dismissed_and_woken_only_by_a_post_that_may` (`exarch/src/exarchate/agent_log/tests/acceptance.rs`).

## See also

[[design/agents|agents]], [[internals/agent-lifecycle|agent-lifecycle]], [[a-key-stops-a-job-never-an-agent]].
