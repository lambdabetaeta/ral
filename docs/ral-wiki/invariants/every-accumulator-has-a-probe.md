# Every accumulator is seen

**A session-lived accumulator in exarch that can refuse or drop something says so, with its figure, when it does; one that grows unseen has a row in `/resources`.**

## Why

- A session lasts days, and the context window is not its only bound: heap, queues, shell values and logs grow too. A bound that cannot be inspected is debugged by restarting the process.
- A bound that speaks when it is met needs no row, for nobody looks for it before.
- A row is a name, a current size, an optional cap, a policy (`coalesce`, `queue`, `reject`, `fold`, `reap`, `warn`, `none (unbounded)`) and a note; a multi-figure accumulator has one row per figure.
- An accumulator whose cap is decided but not enforced states its policy with no cap and a note, never a fake cap and never silence.

## Where

Not mechanically enforced: a review rule. There is no registry: `ProbeRow` and `Policy` are in `exarch/src/card/resources.rs`; the agent's rows (context, log, workers, remnants, inbox, timers, bindings, disk, idle limit) are assembled by `Agent::resource_rows` (`exarch/src/agent/resources.rs`) on its attend thread, the TUI's own (scrollback, views, fleet) by `exarch/src/tui/resources.rs`, as a second card drawn when `/resources` is typed. `resource_rows_survey_the_agents_accumulators` (`exarch/src/agent/resources/tests.rs`) pins the agent's rows.

## See also

[[design/residency|residency]], [[internals/binding-leases|binding-leases]].
