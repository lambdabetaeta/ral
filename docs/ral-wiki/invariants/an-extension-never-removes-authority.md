# An extension never removes authority

**An extension widens one layer once, before it is pushed, and never removes authority the base allowed; only an exclusion removes it.**

## Why

An extension says "also permit this"; an allowance that withdrew authority would make extending a base weaker than not extending it, on any axis, a verb set or an axis the base leaves unrestricted included. An axis the base omits stays unrestricted less the extension's exclusions. Since a stack has no extension, every later layer only restricts.

## Where

- `Grant<Resolved>::extend` is the sole consumer of `Extension` (`core/src/authority/policy/lattice.rs`); `Extension::of` is `pub(crate)`, called by `Grant::resolve_extension` (`core/src/authority/grant/resolve.rs`); exarch extends its ceiling in `compose` before the first push (`exarch/src/policy.rs`).
- Pinned by `law_4_extension_invariant_on_exec`, `law_4_extension_invariant_on_fs`, `law_4_extension_invariant_on_reads_with_run_places`, `law_4_extension_invariant_on_verbs_net_and_gpu` (`core/src/authority/policy/lattice_tests.rs`) and `an_extend_grant_cannot_survive_a_restrict_that_omits_it` (`exarch/tests/integration/policy.rs`).

## See also

[[decisions/261012_authority-is-belnap-evidence|authority-is-belnap-evidence]], [[invariants/a-pushed-layer-only-narrows|a-pushed-layer-only-narrows]].
