---
status: active
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [SpawnGrant, SpawnGrant::resolve, SpawnGrant::push_onto, ProfileResolver, Shell::child_of, resolve_profile, read_grant]
---

# A spawn is one layer, so `grant` is one field

**At the root `--base` and `--restrict` are two acts; at a spawn both are the same act, pushing one layer onto a stack already there, so a child's authority is one `grant` field.**

```text
grant: `inherit | `confined | `read-only | `edit-only | `reasonable | `restrict R
```

`R` is a capability record written in the parent's shell, in the vocabulary of `grant [...] { body }` and the bake-in profiles.

## Context

- At the CLI, `--base` establishes a ceiling with nothing beneath it, so a looser profile grants more; `--restrict` pushes a layer the per-check fold ANDs with the rest ([[map/exarch/policy|policy]]). Two acts, because at the root they differ.
- At a spawn they do not differ. `Shell::child_of` restores the parent's grant stack and pushes the child's layer onto it, so even a named profile can only narrow. Two fields would be two spellings of one answer, plus a rule for writing both.

## Decision

- **One field, six spellings.** A bake-in name is one way to say what the layer is, a literal record another. The CLI keeps its two flags: they are two acts, and the mirror worth having is in the vocabulary of values, not of flags.
- **`` `inherit `` is the layer that says nothing**, in the spelling the sibling fields `provider` and `model` use for no opinion ([[map/exarch/builtins|builtins]]).
- **`R` is decoded, not typed.** The `grant` row of `exarch-agents` is open, and `R` is admitted at run time as first-order data and decoded by `Grant::decode` against the same declared keys that `grant [...] { body }` and every bake-in pass through ([[map/core/authority|authority]]). A misspelt key earns the sentence the same mistake earns in a `grant` block or a `--restrict` file.
- **The written record crosses as data.** `SpawnGrant { Inherit, Profile(String), Restrict(Grant) }` travels beside the image ([[design/engine-protocol|engine-protocol]]). A record's `cwd:`, `~` and `tempdir:` places must resolve against the child's working directory, which for a wire spawn only the guest stands in, so resolution happens in the child ([[design/capability-freeze|capability-freeze]]). `Grant<Resolved>` carries resolved paths.
- **The child resolves its layer last.** `Shell::child_of` reads the parent back (re-holding inherited exclusions), constructs the child, then `SpawnGrant::push_onto` resolves the one layer against the child's cwd and pushes it. `` `inherit `` is the root layer, a profile name goes to the host's `ProfileResolver`, and `` `restrict `` resolves its written grant.
- **Non-escalation is structural.** An `R` claiming authority the parent lacks is ANDed away, with no comparison against the parent ([[invariants/a-pushed-layer-only-narrows|a-pushed-layer-only-narrows]]). The ceiling stays mandatory at the spawn site ([[map/exarch/agent|agent]]).
- **No self-denial for `` `restrict ``.** `--restrict` denies the restriction files' own paths so an agent cannot rewrite them; a spawn's `R` is a value the child never holds, so there is nothing to protect. The credential deny lives beneath every child ([[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]]).

## Rejected

- **Two fields, profile and restrict, at the spawn:** two spellings of one act.
- **`` `dangerous `` at a spawn:** it named the lattice top, which ANDed with the parent leaves the parent's authority as it is, so a `confined` parent spawning a `` `dangerous `` child got a confined child. At the root ⊤ means no ceiling and is genuinely dangerous; at a spawn it means no opinion, so `` `dangerous `` stays a `--base` name only.
- **A static type for `R`:** a second description of the capability keyset, in another language, kept in step by hand.
- **Sending a resolved grant:** would interpret paths relative to the spawn site.
- **`minimal` as a spawn name:** its `exec` is directory prefixes alone, leaving a child unable to run `ls` with no way to ask; `` `restrict `` narrows the parent and does not reopen this.

## Where

- `SpawnGrant::{resolve, push_onto}` and `ProfileResolver`: `core/src/shell/grant/spawn.rs`.
- `Shell::child_of`: `core/src/shell/runtime/state/construct.rs`.
- `read_grant`: `core/src/shell/grant/decode.rs`.
- `resolve_profile`, exarch's profile resolver: `exarch/src/policy.rs`.
- See also [[design/agents|agents]], [[design/grant|grant]], [[internals/capability-enforcement|capability-enforcement]].
