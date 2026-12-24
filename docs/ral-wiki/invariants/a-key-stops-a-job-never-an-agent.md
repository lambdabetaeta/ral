# A key stops a job, never an agent

**Esc and Ctrl-C stop only the focused tab's current job; no key ends an agent.**

## Why

- Interrupting work ("stop what this tab is doing") and ending an agent ("tear down this delegation tree") are different acts. A cancel key must do only the first, and only to the tab in front of the human.
- Stop cancels the exchange with `Interrupted`. The agent's helpers, schedules and loose workers survive, and the agent stays steerable.
- Ending an agent is explicit: `/close`, quitting the UI, `` exarch-agents `dismiss `` for one's own helper, `` `stop `` aimed at a descendant, or the fleet's end.

## Where

- `KeyAction::Stop | KeyAction::Cancel` call `Window::stop(focused)`, which sends a Stop naming the job the window sees and the run's life, and nothing else (`exarch/src/tui/app.rs`, `exarch/src/window.rs`).
- `AgentAddress::stop` marks the matching job stopped, cancels its exchange and recalls queued human text in one critical section of the run lock; a stale id does nothing (`exarch/src/bus/mailbox/ops.rs`); a window's Stop of a job that is over is refused (`exarch/src/bus/act.rs`).
- Tests: `escape_and_ctrl_c_stop_the_recorded_root_or_helper_job_and_recall_text`, `escape_on_a_root_with_a_working_helper_keeps_the_helper_and_its_report_continues_the_job` (`exarch/src/tui/app/tests.rs`).

## See also

[[design/agents|agents]], [[internals/agent-lifecycle|agent-lifecycle]], [[internals/signals-and-gestures|signals-and-gestures]], [[invariants/an-interactive-interrupt-never-escalates|an-interactive-interrupt-never-escalates]].
