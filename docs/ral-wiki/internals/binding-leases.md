---
verified_at_commit: 5068104a
verified_at_date: 2026-12-14
anchors: [BindingLedger, BindingLease, BindingLedger::prune, Shell::run_under, Shell::note_define, Toplevel::referenced_names, Mentions, pins_live_work, Handle::Withheld, BINDING_IDLE_CALLS, arm_session_ledgers]
---

# Binding leases

**An exarch agent's top-level names expire after `BINDING_IDLE_CALLS` (256) source runs without a textual mention; ral's binding semantics are otherwise untouched, and an unarmed host never expires anything.** A model treats top-level `let` as scratch and never erases it. The ledger (`BindingLedger`) removes such a name at a ready boundary; afterwards the name reads exactly as one never bound. A host that never arms the ledger, as the REPL does not, observes no expiry.

## What is leased

**Only names the agent binds at session scope after arming.**

- Arming seals every name visible at that moment (the prelude, the agent library, host seeds) as *baseline*, permanently exempt. A shadow of a baseline name is itself baseline, so a prune never un-shadows an older meaning. exarch arms in `arm_session_ledgers`, so a rebooted engine reseals.
- A child built from a marshalled parent arms from the parent's lease and seals every inherited name as baseline; it leases only names it writes itself.
- A name only the signature Σ answers (a native, an unshadowed prelude function) is never a ρ entry, so it is never a candidate.
- `Shell::note_define` is the one stamp, called for each name a top-level `let`, pattern or recursive group installs under `Mode::Session`. Bindings inside blocks, lambdas and `use` bodies are not session names.
- A name a host binds directly (`set_var`, a host verb) was written by no session-mode `let`: it belongs to the host and is never leased.

## The clock and use

**The clock counts source runs; use is read off program text.** The rule is stated in [[invariants/a-lease-is-renewed-by-mention-alone|a lease is renewed by mention alone]].

- `Shell::run_under` ticks once at a source run's entry, before the checkpoint and before compiling, so a run that fails to parse or check, or panics, ages leases without renewing them. A check-only run and a hook run neither tick nor renew. No wall clock exists.
- After a successful compile, `Toplevel::referenced_names` renews every name the program mentions. It is the `Mentions` walk that builds each node's `Occ`: a nested node contributes its stored occ, so the harvest is linear and a stored body's names count once, on the run that compiled it.
- The harvest over-approximates (bound and free names, taken branch or not), which only lengthens a lease.
- A rebind restamps through `note_define`.

## Pruning

**A ready boundary prunes once per settled source run, while the run's frame is still installed.** A hook run and a panicked run are no ready boundary.

- Prune runs only when the run has a surface sink; otherwise the ledger is left untouched for a later run.
- Each name idle past the bound is examined in sorted order:
  - absent from ρ (the host replaced the environment without that name, as `Staged::publish` over a stale stage does): there is nothing to prune, so its entry is dropped silently;
  - its value reaches a live (`running` or `stopping`) handle by `pins_live_work`: kept and re-examined next boundary;
  - otherwise unset, value and scheme together, and reported as one `Notice::Prune` of `Pruned { name, idle_calls, kind }`.
- `pins_live_work` walks lists, maps, tag spines and a partial builtin's supplied arguments in a loop, never a block's capture. A `Handle::Withheld` pins nothing ([[invariants/no-live-handle-reaches-a-child|no live handle reaches a child]]).
- exarch records the notice as a forensic `Prune` row; the model is told nothing. Naming the name again is an ordinary static `undefined variable` error.
- A run's panic checkpoint is the environment, the context and the ledger that annotates the environment. It is taken at run entry, after the tick and any earlier prune, so a restore brings back no pruned name, and a binding the panicked run wrote leaves no lease and no large-binding notice.

**Large bindings are a separate axis.** `note_define` queues a notice whenever the value's shallow size meets `large_binding_bytes` (1 MiB in exarch), whatever the name's age or baseline status. The ready boundary writes it to stderr, sink or no sink, so it reaches the model in its tool result.

## Captured values

**Pruning a name never touches a closure that captured it.**

```
let big = <5 MB of text>
let f = { … $big … }        # f is called every run
```

- A thunk's environment is restricted at formation to the names its body mentions ([[invariants/a-closure-keeps-only-what-it-mentions|a closure keeps only what it mentions]]).
- Every run that calls `f` mentions `f`, never `big`; `big`'s mention is harvested once, when `f` is compiled. `big` expires and `f` keeps working: its capture holds `big`'s value, and the session ρ is persistent, so the unset cannot reach it.
- The bytes stay resident until `f` itself is pruned or rebound. The large-binding notice steers the model toward binding a path instead.

A settled worker's registry entry expires on the same clock under its own retention bound; see [[internals/workers|workers]].

See [[map/core/shell-state|shell-state]], [[map/exarch/agent|agent]], [[decisions/260926_a-closure-keeps-only-what-it-mentions|a closure keeps only what it mentions]].
