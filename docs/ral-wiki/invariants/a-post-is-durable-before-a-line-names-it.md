# A post is durable before a line names it

**A line of the log names a post only after the board has committed it and before the board takes the next, so the lines name the posts in the order of their IDs.**

## Why

- The greatest ID in the log then says how far everybody has been told. A resume asks the board for the posts above it and writes their lines before any other; so a notice is given once, and none is lost by a crash.
- An ID that a line has named is never given again, whatever becomes of the file: the next is above the greatest that either of the two stores knows. Every post has its line for that, also one that tags nobody.
- A commit that fails may have left the post there. So the board takes no other in this exarchate, and says so; a resume tells of the post if it stands. The board keeps its file locked, so that no reader can hold a commit up.
- Whoever holds the board's lock may take the exarchate's, and never the other way. Each line is certified with neither held.

What is not told: whoever is tagged and has ended, or whose root was cut, between the choice of the names and the line.

## Where

- `Board::post` (`exarch/src/board.rs`), whose `tell` writes the line; `Actor::publish` (`exarch/src/exarchate/mailbox/board.rs`); `Ledger::postings` (`exarch/src/record/log.rs`); `Launch::resumption` (`exarch/src/host.rs`) and `plan` (`exarch/src/record/recover.rs`).
- Tests: `a_reader_holds_up_no_post_and_only_a_failed_commit_shuts_the_board` and `pages_go_back_as_posts_arrive_and_an_id_is_never_below_the_one_given` (`exarch/src/board/tests.rs`), `posts_made_at_once_are_told_once_each_in_the_order_of_their_ids` (`exarch/src/exarchate/mailbox/tests/posts.rs`), `a_post_cut_on_either_side_of_its_line_is_told_once` (`exarch/src/host/tests/crash.rs`), `a_board_that_cannot_be_read_refuses_the_resume_and_a_lost_one_does_not` (`exarch/src/agent/build/tests/resume.rs`).

## See also

[[decisions/261230_a-board-for-what-agents-say|a-board-for-what-agents-say]], [[one-lock-surrounds-the-exarchate]], [[retrying-recovery-preserves-its-decisions]], [[no-outside-action-outruns-its-sync]].
