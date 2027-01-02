# A key stops a job, never an agent

**Esc, Ctrl-C and `/stop` stop only what the focused tab's agent has in hand, a job or a command; no key ends an agent.**

## Why

- Interrupting work ("stop what this tab is doing") and ending an agent ("tear down this delegation tree") are different acts. A cancel key must do only the first, and only to the tab in front of the human.
- A Stop cancels what is in hand with `Interrupted`. The agent's helpers, schedules and loose workers survive, and the agent stays steerable. An agent's `stop` ends a job, never a command that the person asked for.
- Ending an agent is explicit: `/dismiss` (never for the session's first agent, [[internals/agent-lifecycle|agent-lifecycle]]), quitting the UI, `` exarch-agents `dismiss `` for one's own helper, or the fleet's end.

## Where

- `KeyAction::Stop | KeyAction::Cancel` and `/stop` call `App::stop_focused`. Where the focused agent is at work it calls `Window::stop`, which sends a Stop naming the job the window sees, if any, and nothing else (`exarch/src/tui/app.rs`, `exarch/src/tui/commands.rs`, `exarch/src/window.rs`). `/stop` is no `AgentCommand`, which would wait for the work to end.
- A window's Stop takes back queued human text and writes `Stopped` in one line; a Stop of a job that is over is refused (`Exarchate::judge`, `exarch/src/exarchate/action.rs`). `Guard::strike` alone makes that row, and cancels the scope as it does, so a Stop does not wait for the disk; `Guard::stoppable` says who may stop what is in hand (`exarch/src/exarchate/mailbox/ops.rs`; `InHand`, `exarch/src/exarchate/live_agent.rs`).
- A stopped job is `Life::Stopping` until `JobSettled`, which the log accepts as stopped only then (`Mail::step_local`, `exarch/src/record/mail.rs`), and which `poll` chooses before anything else (`exarch/src/exarchate/mailbox/next.rs`).
- Tests: `escape_and_ctrl_c_stop_the_recorded_root_or_helper_job_and_recall_text`, `escape_on_a_root_with_a_working_helper_settles_its_job_and_the_report_opens_another` (`exarch/src/tui/app/tests.rs`), `stop_typed_does_what_escape_does` (`exarch/src/tui/tui_loop/tests.rs`), `a_parents_stop_leaves_a_persons_command_alone` (`exarch/src/exarchate/mailbox/tests/jobs.rs`).

## See also

[[design/agents|agents]], [[internals/agent-lifecycle|agent-lifecycle]], [[internals/signals-and-gestures|signals-and-gestures]], [[invariants/an-interactive-interrupt-never-escalates|an-interactive-interrupt-never-escalates]].
