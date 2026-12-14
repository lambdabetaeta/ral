# A banned call is exempt only at a typed site

**Every filesystem, process, network, environment and lock constructor is banned workspace-wide, and the only exemption in production code is a typed site: `site!` wrapping exactly one call, named by a variant of its crate's `Surface` or `Silent` enum.**

Test, example and build code carries one blanket per unit (a test crate root, a `#[cfg(test)]` module, an example, a `build.rs`), never one inside it.

## Why

One lint backs every ban, so a hand-written `allow` for one call silences every banned call in its scope, and its reason is prose no compiler checks. A variant is a value the compiler checks, its doc says why the place is exempt, and the `#[expect]` that `site!` emits makes a stale exemption an error.

## Where

- The bans: `disallowed-methods` in `clippy.toml`, denied for every member through `[workspace.lints.clippy]` in the root `Cargo.toml`.
- The macro and the `Site` trait: `lint/site.rs`, `include!`d by each crate's `site` module.
- Pinned by `no_other_exemption_exists`, `no_group_silences_the_lint` and `every_member_inherits_the_workspace_lints` (`lint/tests/arch/sites.rs`).

## See also

[[decisions/261022_typed-sites|typed-sites]], [[decisions/261022_own-files|own-files]]
