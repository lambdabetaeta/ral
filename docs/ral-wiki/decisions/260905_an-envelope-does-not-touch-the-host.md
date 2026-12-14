---
status: active
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [DenyMask, DenyMask::of, an_absent_deny_is_never_mounted_over, building_an_envelope_never_creates_a_denied_name_on_the_host]
---

# An envelope does not touch the host

**Building a sandbox constructs a view, so it must leave the host filesystem as it found it; on Linux a deny of an absent name therefore mounts nothing.** The rule is stated in [[invariants/a-sandbox-never-creates-a-host-name|a-sandbox-never-creates-a-host-name]].

## Context

- bwrap has no negative path rule, so a deny is a mount laid over the denied name, and a mount needs a mountpoint, which bwrap creates when the name is absent.
- The envelope's writable binds are identity binds of host directories, so that creation lands on the host:
  - under a **read-only** bind it fails with `EROFS` and kills the envelope before the body runs: one deny of `xdg:config/gcloud` on a host without gcloud killed every external under the grant;
  - under a **writable** bind it succeeds, and **the deny creates the very name it forbids**: `deny: ['cwd:/.env']` left an `.env` directory in the project that the user's own tools could never write.

## Decision

- `DenyMask::of` chooses the mask from what stands at the name and masks only what exists: a directory takes an empty `0000` tmpfs, a non-directory a read-only bind of `/dev/null`, a symlink is masked at its resolved target, **an absent name takes nothing**.
- An absent denied name is held by ral's in-process guard alone ([[internals/holding-a-deny|holding-a-deny]]). The guard cannot see a spawned child's own operations ([[design/two-enforcers|two-enforcers]]), so during one launch a child can read a name the host creates, or under a writable bind create the name itself and leave it on the host; the next launch masks it. This is a declared limit ([[design/sandbox-limits|sandbox-limits]]).
- Seatbelt ranges over names and refuses reads and creation of an absent name from the start; Windows carves around the excluded name ([[decisions/260730_path-derived-capability-sids|path-derived-capability-sids]]).

## Rejected

- **Letting bwrap create the mountpoint:** the first failure mode trades the whole session for one deny; the second performs, permanently and outside the sandbox's lifetime, the act the deny prevents.
- The mechanisms that might refuse exactly one new name, and why none does, are in [[internals/holding-a-deny|holding-a-deny]].

## Consequences

- The directory mask refuses its owner too, so a tool writing there is refused honestly. But the tmpfs is the sandboxed uid's, so a child that `chmod`s it back gets private scratch memory at that name, never the denied directory. An immutable mode needs a read-only mount; bwrap refuses `--remount-ro` over its own tmpfs and gives a read-only mount only as a bind, which needs an empty source directory held for the run. Whether the mask is worth that is open.

## Where

- `DenyMask::of` (`core/src/authority/sandbox/linux/shown.rs`): an absent name is `DenyMask::LeftAbsent`, which renders nothing.
- An argv assertion cannot show a sandbox that never launches or a mount that lies, so the argv is pinned by `an_absent_deny_is_never_mounted_over` (`core/src/authority/sandbox/linux/tests/render.rs`) and the host by `building_an_envelope_never_creates_a_denied_name_on_the_host` (`core/src/authority/sandbox/linux/tests/spawn.rs`), which spawns a real envelope.
