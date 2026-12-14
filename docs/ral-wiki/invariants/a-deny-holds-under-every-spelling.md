# A deny holds under every spelling

**An exclusion matches every spelling some filesystem may merge with its name, per component; an allowance matches only its name as stored.**

## Why

Each polarity takes the identity whose error is a refusal. An exclusion that under-merges lets through the create of an equivalent absent name (`.ENV` against a denied `.env` on case-insensitive APFS); an allowance that folded would over-grant on every case-sensitive volume. A refusal that holds only under another spelling says so.

## Where

- `Excluded::matches` compares under the collision key (`collision_fold`, `starts_with_collision`), `RealPath::contains` as stored (`core/src/path/identity.rs`).
- Pinned by `collision_key_merges_what_some_filesystem_merges` and `collision_folds_components_and_stored_does_not` (`core/src/path/identity.rs`), `an_exclusion_holds_every_spelling_and_an_allow_its_own` (`core/src/authority/policy/exec.rs`) and `an_exclusion_withholds_every_spelling_of_its_name` (`core/src/authority/sandbox/carve/tests.rs`).

## See also

[[decisions/261006_denies-hold-under-every-spelling|denies-hold-under-every-spelling]], [[internals/name-identity|name-identity]], [[invariants/grants-judge-objects|grants-judge-objects]].
