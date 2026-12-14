# A lease is renewed by mention alone

**A leased name is renewed only by appearing in a successfully compiled program, or by being rebound; evaluation and enumeration renew nothing, and a failed compile ages leases.**

## Why

A name's use is read off program text, never off execution: the elaborator has seen every name a run can resolve, so the harvest is complete without instrumenting evaluation, and a closure that captured a name does not keep its lease alive ([[internals/binding-leases|binding leases]]). Counting or listing leases must not itself prolong them, or observing the ledger would change what it prunes.

## Where

- `Shell::run_under` ticks the clock once per source run at entry, before `compile_run`, so a run that fails to parse or check ages leases; only after a successful compile does `Shell::dispatch` renew `Toplevel::referenced_names` (`core/src/shell/run.rs`). A check-only run and a hook run neither tick nor renew.
- The only other stamp is `Shell::note_define`, whose binder is itself a mention (`core/src/shell/runtime/state/scope.rs`). Enumeration (`BindingLedger::leased_count`, `Shell::leased_binding_count`) touches no epoch.
- Pinned by `static_failure_ticks_but_renews_nothing`, `run_reference_renews_lease` and `hook_run_neither_ticks_nor_renews` (`core/src/shell/runtime/state/bindings.rs`), and `checks_neither_age_nor_renew_binding_leases` (`core/src/shell/run/tests.rs`).

## See also

[[internals/binding-leases|binding leases]], [[invariants/a-closure-keeps-only-what-it-mentions|a closure keeps only what it mentions]]
