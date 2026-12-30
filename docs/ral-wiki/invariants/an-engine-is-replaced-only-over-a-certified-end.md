# An engine is replaced only over a certified end

**Replacement, `/clear` and rebind install an engine only after the outgoing engine's location certifies that it and its supervised processes have stopped.**

## Why

- A transport failure is not evidence that the outgoing engine's processes are gone; a successor could otherwise run alongside them under different grants.
- Terminal engine loss does not itself seal the agent: the in-flight batch can record its repair before the helper closes or the human root is cut.
- A Stop ends a `/clear` that waits for the old engine, not the need for its end: the engine is severed (`Engine::sever`) and replaced as any lost one (`a_stop_ends_a_clear_that_waits_for_the_old_engine`).

## Where

- `Agent::{swap_engine, retire, lose}` (`exarch/src/agent/build/lifecycle.rs`), `Agent::end_after_work` (`exarch/src/agent/main_loop.rs`), `Engine::end` (`exarch/src/agent/engine.rs`).
- Tests: `uncertified_socket_reap_refuses_replacement_and_ends_cleanly` (`exarch/src/agent/build/tests.rs`), `clear_cancels_workers_and_ends_the_agent_when_outgoing_retirement_is_uncertified` (`exarch/src/agent/build/tests/clear.rs`), `mid_run_loss_answers_the_untouched_suffix_together_with_or_without_replacement` (`exarch/src/agent/exchange/tests.rs`).

## See also

[[internals/agent-lifecycle|agent-lifecycle]], [[a-teardown-cancels-before-it-joins]].
