# A grant is decoded where it lands

**Authored policy crosses hosts as a grant value and recorded narrowings as opaque `RecordedGrants`, both resolved and held only on the engine that enforces them.**

## Why

A position or object identity resolved on one host means nothing on another: a Windows OpenVMM host and its Linux guest disagree on what `/work` is and cannot share `RealPath`s or `ObjectId`s, so a ceiling's `cwd` or `scratch` and any recorded post-ceiling narrowings must be resolved and re-held only on the enforcing engine. Resolving twice could introduce a second set of refusals ([[design/capability-freeze|capability-freeze]]), so a grant one route refuses could be spelled through another.

## Where

- `Grant::resolve` and `Grant::resolve_extension` resolve paths (`core/src/authority/grant/resolve.rs`); `Grant::decode` reads a written grant, which judges shapes, keys and tags and walks nothing, and `read_grant` gives its refusals their axis (`core/src/shell/grant/decode.rs`).
- A grant that arrives as data is decoded by `read_grant` and resolved against the receiving shell's environment: `Shell::resolve_grant` calls `Grant::resolve` (`core/src/shell/grant.rs`). A spawn's `SpawnGrant::Restrict` holds the written grant, resolved in the child (`core/src/shell/grant/spawn.rs`).
- exarch resolves local workspace grants in `exarch/src/policy.rs`. A ceiling elsewhere is a list of written `Grant`s, each base with its extensions (`Ceiling`), sent as `FreshSession.host_config` and resolved by the engine's `EngineDefinition.boot` (`core/src/engine.rs`); at a place its denials are resolved over the machine's variables too ([[design/places|places]]).
- Narrowings above the launch ceiling leave an engine only through `Probe::RecordedGrants` (`core/src/engine/probe.rs`), which seals `Shell::recorded_grants()` into opaque `RecordedGrants` (`core/src/protocol.rs`): what stands above `ceiling_len`, with nothing of the ceiling in it (`GrantStack::above`, `core/src/authority/policy/lattice.rs`, [[design/authority-tables|authority-tables]]). exarch keeps it in `Started.grants` (`AgentLog::grants`, `exarch/src/record.rs`) and hands it back in `FreshSession.recorded`, which `Engine::make` opens, re-holds and lays on the ceiling on the enforcing engine (`core/src/engine.rs`). The host opens it once, before a resume, to refuse an exarchate it could not resume (`reopenable`, `exarch/src/agent/recover.rs`), and applies nothing of what it reads. It does so only for an exarchate in process, where that host is the one that enforces them; at a [[design/places|place]] its engine judges them at the attach.
- A written grant is a `Grant` record whose `Datum` is its only codec (`core/src/authority/grant/value.rs`); tests write `Grant` too, as hosts do.
- Pinned by `a_ceiling_resolves_in_the_receiving_engines_working_directory` (`exarch/src/boot.rs`), `only_narrowings_above_the_launch_ceiling_are_recorded` and `an_origin_that_will_not_read_refuses_the_attach` (`core/src/engine.rs`), `a_narrowing_laid_on_another_ceiling_is_as_one_born_there` (`core/src/authority/policy/lattice_tests.rs`), and `a_layer_resolves_back_from_its_written_form` (`core/src/authority/grant/value.rs`).

## See also

[[invariants/a-grant-has-one-outward-form|a-grant-has-one-outward-form]], [[design/engine-protocol|engine-protocol]].
