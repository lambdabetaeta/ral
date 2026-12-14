---
status: active
verified_at_commit: b94ee5fd
verified_at_date: 2026-12-14
anchors: [site!, Site, Surface, Silent, spelled_parent, utf8, shown]
---

# Typed sites

**A banned call is exempt only as a typed site: `site!` wraps exactly one call under a crate-private enum variant that names the place and why it is exempt, emitted as an expectation.** The rule and its pins are [[invariants/a-banned-call-is-exempt-only-at-a-typed-site|a-banned-call-is-exempt-only-at-a-typed-site]]; this page records why it has this shape.

## Context

A review of structural bug classes set the discipline: **make the bad state unconstructable with a type, and add a lint only to guard the one sanctioned construction site.** The exemption mechanism of that lint was itself unsound. `clippy.toml` bans constructors and raw wrappers under one lint, `clippy::disallowed_methods`, and a legitimate call opted out with a hand-written `#[allow(…, reason = "…")]`:

- **One lint, so exemptions were prose.** An allow names the lint, not the ban, so an allow written for a spelling conversion silenced an `fs::read` as readily; only a scanner reading tags in reason strings held them to a manifest.
- **Function scope masked.** An allow on a function silenced every banned call in its body, including later ones.
- **A stale allow was silent.**

## Decision

- **A site wraps one call**: `site!(Silent::GitRoot, cwd => ancestors())`. The receiver and every argument are evaluated outside the exemption, so a banned call nested in an argument still fires; a chain of banned calls is one site each.
- **The variant is the manifest.** It implements the crate's `Site` trait; `Surface` lists sites that raise a card, `Silent` sites that raise none, and a variant's doc says what the place is and why it is exempt. The enums are crate-private, carry no list and derive only `Clone, Copy`, so `dead_code` reports an unused variant.
- **The exemption is `#[expect]`**, so a site that wraps no banned call is `unfulfilled_lint_expectations`.
- **The macro file is `include!`d into each crate's `site` module, not shared**: an expectation placed by a macro from another crate is never reported unfulfilled, which would lose the stale check.
- **Test, example and build code carries one blanket per unit**: an inner allow at a test crate root, an example or a `build.rs`; an outer allow on a `#[cfg(test)]` module, with nothing inside. Two roots carry a crate-wide blanket (`NON_PRODUCTION_ROOTS`): `ral-guest`, whose whole job is the syscalls the bans route and which links no shell, and the scanner `ral-lint`.
- **A wrong conversion is fixed, not exempted.** `path::utf8` is the one strict conversion of a path to text, `path::shown` the one lossy conversion, for display, `path::spelled_parent` the by-spelling parent for a program's own layout.
- **`lint/tests/arch/sites.rs` states what clippy cannot.** Every occurrence of the lint's name in the workspace (not `vendor/`) must be in `lint/site.rs`, a permitted blanket, or the one third-party exception; no group holding the lint (`clippy::style`, `clippy::all`) may be allowed, expected or warned; every member takes the workspace lints. A `cfg` permits a test blanket only if it implies `test`: `any(test, feature = "test-util")` is the one `any` admitted.
- **Minting the user's own authority takes a typed site:** `Ungoverned::{read, region, write}` are banned ([[decisions/261022_own-files|own-files]]).

## Rejected

- **A shared crate for the macro:** loses the stale check.
- **A list of variants or a registry:** a second statement of the set can disagree with the first; `dead_code` already says every variant is used.
- **An attribute on a function, or on a statement with several calls:** one exemption covers every banned call in scope, the masking this removes.
- **Tags in reason strings, scanned:** a scanner reads text, not types or scopes.

## Consequences

- **The macro binds receiver and arguments once, outside the exemption**, and every limit follows: a reused `&mut` moves (write `&mut *v`); a non-`Copy` by-value receiver moves (write `&x => m()`); a closure argument loses its expected signature (annotate it); two-phase borrows are lost and the result cannot borrow a temporary made in the arguments (bind first); a banned function used as a value becomes a closure with a site inside.
- **Sites are crate-local**, so a library's sites cannot serve a binary of the same package: the product shells live in the `desktop` library, and `synod` and `exarch-gui` are thin binaries.
- **One third-party exception.** `tauri::generate_context!()` in `synod/src/main.rs` and `exarch-gui/src/main.rs` expands to code that prints and exits, and `site!` wraps calls, not macro invocations. Its hand-written `#[expect]` is permitted by file (`TAURI_FILES`) and by the macro it precedes, and is still reported if the expansion stops needing it.
- **Lint reach is the host's.** Windows clippy runs through `cargo xwin`; synod is linted only there. Without the macOS SDK, the macOS-only code of ral, exarch and synod is not linted.

## Where

- `lint/site.rs`: the `Site` trait and `site!`. Each crate's `src/site.rs`: its `Surface` and `Silent`; `core/src/path/site.rs` for the path module; `desktop/src/site.rs` for the product shells.
- `lint/tests/arch/sites.rs`: `no_other_exemption_exists`, `no_group_silences_the_lint`, `every_member_inherits_the_workspace_lints`.
- `clippy.toml`: the bans and the header stating the discipline.
- `spelled_parent` and `utf8` in `core/src/path/lex/name.rs`; `shown` in `core/src/path/show.rs`.
