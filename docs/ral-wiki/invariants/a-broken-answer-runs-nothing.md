# A broken answer runs nothing, and repairs are bounded together

**No call of an answer that broke off is run, and an exchange asks the model to go on at most three times in a row without a call having run.**

## Why

- An answer cut at the output limit or stopped by a filter may hold half a command, and what was to follow the whole ones is not known. So each of its calls is answered `not run`, and the notice after them says why and what to do: put less in one answer.
- A model that breaks off the same way each time would else be asked for ever, at full price.
- One count holds for every cause: a cut answer, a broken stream, an early stop, an empty answer, a missing reply, a round whose calls were all malformed or unknown. Only a call that ran clears it. A program that ral rejects counts as run: finding its mistake is the agent's own work.
- An agent broken off in its work is asked to go on also while a helper or a worker runs, since it waits for neither.
- When the count is spent the agent comes to rest with an error on the record, and a returning agent fails.

## Where

- `settle_turn` answers the calls, `answer` ends a round in which none ran with `Outcome::Unrun` (`exarch/src/agent/deliberate.rs`); `tools::dispatch` says whether a call ran. `Nudges::repair` is the one bound, `BUDGET`, and `Nudges::reset` clears it (`exarch/src/agent/nudge.rs`).
- Tests: `a_broken_answer_runs_none_of_its_calls_and_answers_each` (`exarch/src/agent/deliberate/tests/scripted.rs`); `an_agent_that_runs_nothing_comes_to_rest_and_says_so` (`exarch/src/agent/attend/tests.rs`).

## See also

[[invariants/an-exchange-ends-ready|an-exchange-ends-ready]], [[internals/provider-fault-recovery|provider-fault-recovery]], [[internals/agent-lifecycle|agent-lifecycle]].
