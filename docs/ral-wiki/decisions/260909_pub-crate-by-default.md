---
status: active
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [test_access, test-util, scheme!]
---

# `ral-core` is `pub(crate)` by default, so `dead_code` can see

**An item in `ral-core` is `pub` only where a consumer outside the crate names it, and `pub(crate)` otherwise; tests reach internals through the feature-gated `test_access` module.**

## Context

- A `pub` item is invisible to `dead_code`, since the crate might be a library someone links, so a crate that publishes its internals is never told when one dies. A function whose last caller was deleted stayed for months.
- The intended surface is small: a baked prelude, one boot call and the run entry point ([[decisions/260610_host-embedding-api|host-embedding-api]], [[decisions/260618_run-turn-is-host-api|run-turn-is-host-api]]).
- The residue is found mechanically: rewrite every `pub` in `core/src` to `pub(crate)`, compile every workspace consumer with all targets, widen back exactly what the compiler names, repeat to a fixed point.

## Decision

What stays `pub` is one of five things:

- **A name an outside consumer uses**, the fixed point's residue.
- **A public enum's variant payload or a public struct's field type.** A variant field's visibility is its enum's, so `ir::Val::List(Vec<ValListElem>)` keeps `ValListElem` public. `private_interfaces`, denied with all warnings, enforces this and bounds how far narrowing can go.
- **A path inside a `#[macro_export]` body** (`dbg_trace!`, `baked_prelude!`), since it expands in the host crate.
- **A name used by an example or build script** (`ral/build.rs` and `exarch/build.rs` call `boot::bake_prelude`). CI compiles both, so a narrowing checked on libraries alone breaks the build.
- **The `scheme!` family**, whose arms expand to `pub fn`. Per-arm visibility would thread a `$vis` through every call site, and an argv builtin's row names each member, so none can be stranded silently.

**Tests reach internals only through `core::test_access`**, gated on the `test-util` feature, which core's self-dev-dependency turns on for its own test targets. Core's integration tests link `ral-core` as an external crate, so an internal a test asserts on would otherwise be public to every embedder. Each entry reaches a `pub(crate)` item behaviourally, never by handing out core's representation ([[design/exarch-architecture|exarch-architecture]]). With the feature off the module does not exist, and `dead_code` still sees the items behind it.

An item reached only by platform-conditional or test code says so with `cfg` or a `cfg_attr(not(test), allow(dead_code))` narrowed to its platform. `ral-guest` is binary-only for the same reason: library reach would hide dead guest code.

**No lint enforces the rule**: `clippy::redundant_pub_crate` is allowed workspace-wide, because an explicit `pub(crate)` documents reach. It is kept by review.

## Rejected

- **Visibility as documentation of intent:** it leaves the compiler unable to report an item with no callers.

## Consequences

- **`dead_code` is a live signal in core**: a commit that strands a function does not compile clean.
- Narrowed items lose clippy's `avoid_breaking_exported_api` exemption, so `unused_self`, `trivially_copy_pass_by_ref`, `unnecessary_wraps` and kin are fixed rather than allowed.
- An item alive on one platform reads as dead on the others, so the cross-target checks (`just check-x86`, `just check-arm64`) are load-bearing.
- The blind spot shrinks but does not close: a stranding among items that stay `pub` is missed, and widening by name keeps a needed name's homonyms public.
- `private_intra_doc_links` is allowed, so rustdoc links into private items still resolve.

## Where

- `core/src/test_access.rs` and its gate in `core/src/lib.rs`; the self-dev-dependency in `core/Cargo.toml`.
- The `scheme!` exemption is stated at the macro, `core/src/typecheck/builtins.rs`.
- `redundant_pub_crate = "allow"` and `private_intra_doc_links = "allow"` in the workspace `Cargo.toml`.
