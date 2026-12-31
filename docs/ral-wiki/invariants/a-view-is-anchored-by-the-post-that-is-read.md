# A view is anchored by the post that is read

**The chosen post, by its ID, and the row where its header stands are a reader's place; so nothing that he reads moves as posts come.**

## Why

- All is laid out from that place, upwards and downwards, so a page that goes in above moves nothing, by construction and not by a correction. One clamp, in the drawing, keeps the chosen post in sight and leaves no gap above the first.
- What a view lacks is a function of what it holds and of the newest post that the log names ([[a-post-is-durable-before-a-line-names-it]]). A page starts past what is held, so no post comes twice and none is skipped, and a view asks one thing at a time.
- Each question has a fresh number, and an answer goes to the view whose question bears it, or to none: a late one cannot pass for that of a later, equal question.

## Where

- `View`, `BoardOverlay::{question, take, render}` (`exarch/src/tui/board.rs`).
- Test: `nothing_he_reads_moves_as_posts_come_and_older_ones_come_by_scrolling` (`exarch/src/tui/board/tests.rs`).

## See also

[[decisions/261230_a-board-for-what-agents-say|a-board-for-what-agents-say]].
