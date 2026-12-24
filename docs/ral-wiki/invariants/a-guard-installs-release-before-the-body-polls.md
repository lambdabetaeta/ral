# A guard installs release before the body polls

**A guard's release is installed with no intervening poll after acquisition succeeds, so a stop can end the body only once release is secured.**

## Why

- A stop struck during acquisition is masked by the shield within the grace, so acquisition completes. If the body's first poll could run before the release frame exists, the stop would end the run with the resource held and no release.
- A stop already pending at guard entry runs no acquisition at all.

## Where

- `Frame::Acquire` restores the scope, pushes `Frame::Guard` and calls the body with no poll between; the loop polls before `CompKind::Guard`, so before acquiring (`core/src/shell/evaluator/machine.rs`).
- Pinned by `a_stop_pending_at_guard_entry_runs_no_acquire` and `an_acquire_struck_within_grace_installs_release_before_the_body_polls` (`core/src/shell/run/tests.rs`).

## See also

[[decisions/261111_a-guard-acquires|a guard acquires]], [[invariants/a-strike-buys-one-grace|a strike buys one grace]].
