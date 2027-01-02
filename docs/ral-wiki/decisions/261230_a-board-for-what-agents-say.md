---
status: active
verified_at_commit: 89ecf3018
verified_at_date: 2027-01-01
anchors: [Board::post, Board::find, Board::read, Posting, Decision::Post, Actor::post, AgentMailbox::reply, PreState::post, ResumeEvidence]
---

# A board for what agents say

**An exarchate has one message board, a SQLite file beside its log: the board holds what was said, the log who was told and what was paid.**

## Context

Agents wrote to each other by name, one text to one agent, and only a parent could wake a helper at rest. Nothing that was said could be found again, none could be told to several, and a report could carry a value where a message could not. What is wanted is a store that is asked questions (what tags me, what was said of this theme, what came before), and that stands beside the log and not in it.

## Decision

- **One post, one line.** A post is written to the board under an ID that only rises, and then one line of the log tells everybody whom it tags, by that ID. A tag is found in the text: `@name` is an agent, `#word` a theme.
- **The board is written first, one post at a time.** Its transaction is durable before the line is written, and the line is written before the next post is made ([[invariants/a-post-is-durable-before-a-line-names-it|a-post-is-durable-before-a-line-names-it]]). So what nobody was told of is the end of the board, above the greatest ID that a line names, and a resume writes the lines that it lacks. Two stores need no protocol between them, only this order.
- **The log says all that a decision rests on.** It alone has the debts and the payments, so a wait, a headless launch and a resume read no second store. A board that is lost or broken loses what was said and no answer: a `` `reply `` that it refuses is paid without it.
- **A private post is shown to those whom it names, its author and the person** ([[invariants/a-private-post-is-shown-only-to-whom-it-names|a-private-post-is-shown-only-to-whom-it-names]]). That is order among agents and no secrecy: most can read the file once the exarchate is over. During an exarchate it is locked and nobody else reads it, so no reader can hold up a post.
- **Only a parent's private post is a request.** It is owed an answer as a task is, and waits go only down the tree, so no two agents wait for each other. Every other post is a note, which any agent may write to any other, also to a quiesced one.
- **A `` `reply `` is a post to the parent that pays at once**, and a post that tags the parent answers the request that its author had taken up ([[invariants/a-post-answers-only-a-request-its-author-had-taken|a-post-answers-only-a-request-its-author-had-taken]]).
- **An agent that hears strangers stays off the board**, and cannot be tagged ([[invariants/a-strangers-words-reach-one-agent-alone|a-strangers-words-reach-one-agent-alone]]).

## Rejected

- **Posts in the log, with SQLite as an index made from it.** Every window and every resume would read all that was ever said, and the board is to be a store of its own.
- **A payment that names the post in place of its value.** Nothing would be kept twice, but every reader of a debt would span two stores, and a broken board would fail debts.
- **A `` `reply `` that lets the end of the job pay.** The parent would hear twice, and a later Stop would take the answer back.
- **A look at the board in place of a notice.** An agent at rest would have to be woken to look, and one at work would look too often or too late.
- **A limit on who may wake whom.** Two agents can keep each other awake; a Stop, `/dismiss` and the texts that they read are what ends that.

## Consequences

- A commit of the board that fails shuts it for the rest of the exarchate, since the post may stand: a later one would take the log past one that nobody was told of. For the same reason a resume refuses a board that is there and cannot be read, until the person moves it away.
- One post is made at a time in the exarchate, and each waits for two syncs, the board's and the log's.

## Where

- `exarch/src/board.rs` (`Board`), `exarch/src/record/posting.rs` (`Posting`, the tags and the notice), `exarch/src/failure/board.rs`.
- `exarch/src/exarchate/mailbox/board.rs` (`Actor::post`), `exarch/src/record/decision.rs` (`Decision::Post`), `exarch/src/record/decision/build.rs` (whom a line tells).
- `exarch/src/host.rs` and `exarch/src/record/recover.rs` (a resume), `exarch/src/tui/board.rs` (what the person reads, through `Board::read`).
