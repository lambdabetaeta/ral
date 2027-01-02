# Folders change only while nobody else works

**Folders change, and a root is rebound, only while nobody else works: the root makes the change itself once its job is over and no other agent has an item in hand or a shell still to end, and until it is done nobody takes up another.**

## Why

A change replaces what the agents can reach, and on this computer the root's engine and grants. A running exchange or command borrows the old ones, so a change is safe only between items.

## Where

- `poll` offers an `AgentCommand::Folder` only with no job open and `State::others_work` false, and meanwhile offers nothing behind it but the reports that an open job is owed; while `State::barred`, no owner is offered an input, command or join, or takes events that would start an agent (`exarch/src/exarchate/mailbox/next.rs`, `exarch/src/exarchate/state.rs`).
- `Agent::change_folders` alone calls `Agent::rebind`, which refuses a fleet with more than one root (`exarch/src/agent/folder_host.rs`, `exarch/src/agent/build/lifecycle.rs`); `take_front` refuses the command of a helper (`exarch/src/agent/command.rs`).
- Pinned by `a_change_waits_for_the_open_job_without_keeping_it_open`, `a_change_waits_until_every_other_agent_rests`, `a_job_hears_the_report_that_it_is_owed_before_a_change_that_waits`, `a_change_in_hand_bars_everybody_until_its_owner_asks_for_more` and `a_listener_hears_during_a_change_takes_it_after_and_stays` (`exarch/src/exarchate/mailbox/tests/folders.rs`), `a_change_of_folders_is_refused_a_helper` (`exarch/src/agent/command/tests.rs`) and `rebind_engine_refuses_multi_root_fleet` (`exarch/src/host/tests.rs`).

## See also

[[one-lock-surrounds-the-exarchate]], [[internals/a-folder-change|a-folder-change]], [[internals/agent-lifecycle|agent-lifecycle]] (the rebind order), [[decisions/261125_hot-shared-folders|hot-shared-folders]], [[map/exarch/agent|agent]].
