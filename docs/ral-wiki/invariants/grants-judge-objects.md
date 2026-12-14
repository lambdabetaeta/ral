# Grants judge objects

**Every grant authority is judged on the object a path's walk reached, never on its spelling: an allowance is the position its walk reached, an exclusion the objects its walk held.**

## Why

Authority attaches to what the kernel touches; a name is only a route to it. An allowance judged by spelling follows whatever a writable name is repointed to, and an exclusion judged by spelling is escaped by a second name for the object. An access is judged where its own walk lands, so a link planted in a granted region is matched at its target; an exclusion holds the name's object and, for a link, its target's, so a new name for either is caught. The spelling is kept for display only.

## Where

- Containment is decided in `core/src/path/identity.rs` alone: `path_within` and `path_within_str` are `pub(super)`, and every other caller asks `RealPath::contains` or `Excluded::matches`.
- `clippy.toml` bans `Path::starts_with`, `strip_prefix`, `ancestors`, `components` and `parent` outside `path/`; an exemption is a typed site ([[invariants/a-banned-call-is-exempt-only-at-a-typed-site|a-banned-call-is-exempt-only-at-a-typed-site]]).
- Pinned by `the_string_containment_helpers_gain_no_caller` (`lint/tests/arch/sites.rs`).

## See also

[[decisions/261021_one-path|one-path]] (an allowance keeps its decode-time meaning), [[invariants/a-deny-holds-under-every-spelling|a-deny-holds-under-every-spelling]], [[design/capability-freeze|capability-freeze]].
