# A private post is shown only to whom it names

**The board gives a private post to its author, to the agents that it tags and to the person, in every view, and to anybody else it says no more than of a post that never was.**

## Why

- The two askers have two functions: an agent asks by `find`, the person, who sees all, by `read`, which the window's hub alone calls.
- One clause (`VISIBLE`) stands in every question of `find`, so no view can forget it. An ID that is hidden, unknown or lost has one refusal.
- A name is resolved to an `AgentId` as the post is made, and the board keeps that. A later agent of the same name reads nothing that was private to the first.
- A helper that a `/clear` of its parent has ended can say nothing into the new conversation: a line does not tell an ancestor whose epoch began after the author's birth, live or at a resume.
- It is order and no secrecy: the file lies in the exarchate's folder, which most grants let an agent read once the exarchate has let go of its lock, and the agents are told to post no secrets.

## Where

- `VISIBLE`, `Board::find` and `Board::read` (`exarch/src/board.rs`); `Hub` (`exarch/src/window/serve.rs`); `PreState::post` (`exarch/src/record/decision/build.rs`); `answer` (`exarch/src/agent/enquiry/board.rs`).
- Tests: `a_private_post_is_in_every_view_of_whom_it_names_and_in_no_other` (`exarch/src/board/tests.rs`), `a_post_is_not_told_to_an_ancestor_that_has_begun_afresh` (`exarch/src/record/log/tests.rs`), `a_post_is_answered_and_read_back_by_those_who_may` (`exarch/src/agent/enquiry/tests/agents.rs`).

## See also

[[decisions/261230_a-board-for-what-agents-say|a-board-for-what-agents-say]], [[a-strangers-words-reach-one-agent-alone]], [[every-open-helper-belongs-to-its-parents-current-epoch]].
