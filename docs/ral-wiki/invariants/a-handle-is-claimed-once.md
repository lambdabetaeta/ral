# A handle's result is claimed once

**A handle's result is claimed atomically exactly once, by `await`, `race`, `cancel` or its gather's join; `poll`, `is-done` and `first-settled` never claim.**

## Why

- A claim is one transition under the handle's state lock, so of two claimers exactly one wins, and the winner moves the result out instead of copying it from a cache every reader could reach.
- Bytes therefore leave a handle once: a worker's output is replayed by the one claimer and by no other.
- A claim can precede the end: `cancel` on a `running` worker moves it to `stopping`, discarding its result when it ends.
- A loser's behaviour is fixed: a second `await` replays nothing and fails (`await: worker was already claimed`); `race` and `first-settled` skip a claimed handle and fail only when every handle is claimed; a second `cancel` does nothing; the gather's join skips it.

## Where

- `HandleInner::claim_ready` and `HandleInner::claim_and_stop` (`core/src/shell/concurrency/handle.rs`); `join`, `await_handle`, `race`, `first_settled` (`core/src/shell/concurrency/join.rs`).
- Tests: `competing_claimers_yield_exactly_one_winner` (`core/src/shell/concurrency/handle.rs`); `a_second_await_finds_the_result_claimed`, `claimers_remove_the_entry_and_poll_never_does`, `a_settled_poll_leaves_the_handle_to_await`, `is_done_reports_terminal_states_without_claiming_or_reraising`, `cancel_after_await_is_nothing` (`core/src/shell/builtins/concurrency/tests.rs`).

## See also

[[internals/workers|workers]], [[invariants/a-poll-never-consumes|a-poll-never-consumes]], [[invariants/await-is-the-block-run-here|await-is-the-block-run-here]], [[invariants/a-worker-ends-with-its-children|a-worker-ends-with-its-children]], [[decisions/261020_gather|gather]]; `docs/SPEC.md` §11.2.
