# An extension never removes authority

**An extension widens one layer once, before it is pushed, and never removes authority the base allowed; only an exclusion removes it.**

## Why

An extension says "also permit this"; an allowance that withdrew authority would make extending a base weaker than not extending it, on any subject, one that the base leaves unrestricted included. Such a subject stays unrestricted less the extension's denials: naming `git` in it takes no other program away. Since a stack has no extension, every later layer only restricts.

## Where

- `Layer::extend`, the union of every list, is the sole consumer of `Extension` (`core/src/authority/policy/lattice.rs`); `Extension::of` is `pub(crate)`, called by `Grant::resolve_extension` (`core/src/authority/grant/resolve.rs`), which leaves out the `` `any `` that `Grant::filled` gives a grant. `Grant::resolve_extended` resolves a base with its extension at once; exarch extends its ceiling in `compose` before the first push (`exarch/src/policy.rs`).
- Pinned by `an_extension_joins_the_evidence_of_every_judgment`, `an_extension_unions_verbs_and_keeps_either_veto` (`core/src/authority/policy/lattice_tests.rs`) and `an_extension_adds_to_the_profile_but_never_survives_a_restriction` (`exarch/tests/integration/policy.rs`).

## See also

[[decisions/261012_authority-is-belnap-evidence|authority-is-belnap-evidence]], [[invariants/a-pushed-layer-only-narrows|a-pushed-layer-only-narrows]].
