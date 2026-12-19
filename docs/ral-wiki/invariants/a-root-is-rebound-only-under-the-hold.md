# A root is rebound only under the hold

**A root's engine is rebound only while the caller holds the fleet's hold, which is granted only when no agent has an item in hand and bars every uptake while held.**

## Why

Rebinding replaces the engine and grants under a live agent. That is safe only between items: while an exchange or command runs, its shell borrows the old engine. A hold is the fleet's activity barrier closed: it is granted only while no lease is out, and while it lives no agent takes up an item, so no exchange runs and no engine is dialled.

## Where

- `Host::rebind_engine` takes `hold: &mut Hold` and asserts it is its own fleet's (`Hold::belongs_to`, `exarch/src/bus/barrier.rs`), and refuses a helper and a fleet with more than one root (`exarch/src/host.rs`); `Host::try_hold` takes the hold and never waits.
- `Barrier::try_hold` and `Barrier::lease` (`exarch/src/bus/barrier.rs`) are exclusive. `AgentMailbox::next` takes a lease before lending an input, a command or a join (`exarch/src/bus/mailbox.rs`); a rebind is served before lending.
- Pinned by `rebind_engine_panics_on_foreign_hold` (`exarch/src/host/tests.rs`), `a_hold_is_granted_only_while_no_lease_is_out_and_shuts_out_leases` (`exarch/src/bus/barrier.rs`) and `an_item_in_hand_bars_a_hold_and_a_hold_bars_the_next_item` (`exarch/src/bus/mailbox/tests/hold.rs`).

## See also

[[internals/agent-lifecycle|agent-lifecycle]] (the rebind order), [[decisions/261125_hot-shared-folders|hot-shared-folders]], [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]], [[map/exarch/agent|agent]].
