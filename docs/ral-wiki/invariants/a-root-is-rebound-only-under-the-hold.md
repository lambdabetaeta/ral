# A root is rebound only under the hold

**A root's engine is rebound only while the caller holds the fleet's hold, which is granted only when no agent has an item in hand and bars every uptake while held.**

## Why

Rebinding replaces the engine and grants under a live agent, which is safe only between items: a running exchange or command borrows the old engine. The hold is one mark under the run lock, taken only while no desk is active, and no owner takes up an item while it stands.

## Where

- `Host::rebind_engine` takes `hold: &mut Hold` and asserts it is its own run's (`Hold::belongs_to`), and refuses a helper and a fleet with more than one root (`exarch/src/host.rs`); `Host::try_hold` takes the hold and never waits.
- `Run::try_hold` and `Hold`'s drop (`exarch/src/bus/hold.rs`). `poll` lends no input, command or join while the hold stands, and serves a rebind before lending (`exarch/src/bus/mailbox/next.rs`).
- Pinned by `rebind_engine_panics_on_foreign_hold` (`exarch/src/host/tests.rs`), `a_hold_is_granted_only_while_no_lease_is_out_and_shuts_out_leases` and `an_item_in_hand_bars_a_hold_and_a_hold_bars_the_next_item` (`exarch/src/bus/mailbox/tests/hold.rs`).

## See also

[[one-lock-surrounds-the-run]], [[internals/agent-lifecycle|agent-lifecycle]] (the rebind order), [[decisions/261125_hot-shared-folders|hot-shared-folders]], [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]], [[map/exarch/agent|agent]].
