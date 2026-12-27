---
status: active
verified_at_commit: e7f8f874
verified_at_date: 2026-12-19
anchors: [Binds::open, Bind, render_objects, bwrap_argv, bwrap_command, SandboxFeatures, FdSlot, open_nofollow]
---

# The envelope mounts by handle

**Every granted source is opened by ral without following symlinks and bound into the envelope by descriptor, so the child sees the object the grant judged.**

## Context

`bwrap --ro-bind X X` resolves `X` in the host at mount time, following symlinks. Between rendering the projection and the mount, any same-uid writer, a concurrent confined child included, can `mv X moved; ln -s elsewhere X`, and the envelope shows `elsewhere` at `X`. The grant judged one object and the kernel mounted another.

## Decision

**One step opens what a launch mounts: each object once, by a walk that refuses every link, with one descriptor lent per bind; the argv names the descriptor (`--ro-bind-fd`, `--bind-fd`), never the source path.** The argv and the handoff are two readings of one table.

- **Objects and spellings.** A rendered path is its canonical object plus the names that reach it. The object is bound at each spelling (`/bin` on a merged-`/usr` host shows `/usr/bin`'s handle), unless the spelling lies within another bind, where the host already shows its own symlink.
- **Coverage.** A read-only bind within another bind is dropped; a writable one only within a writable one, since a read-only mount inside a writable prefix would deny writes the grant admits.
- **Absent and raced.** A missing object drops its bind, the open deciding with no window before the mount. A permission refusal drops a system default no grant names and refuses a prefix the grant names. A name that now reaches another object, or a walk that meets a symlink, refuses the launch and names it.
- **The trampoline is lent by descriptor too:** bwrap's payload is `/proc/self/fd/<slot>` of ral's boot pin, so every envelope shape execs the same inode.
- **No by-name fallback.** A probe, kept once it has answered, checks that this bwrap builds an envelope, mounts a lent descriptor, and refuses a destination redirected by a symlink; a bwrap that fails any refuses every confined launch in its own words.
- **Still by name,** having no host source to hold: the tmpfs mounts, `/proc`, `/dev`, `--dev-bind / /` under an unrestricted fs, the GPU nodes (kernel-owned trees no unprivileged process renames into), and the deny masks, whose source is `/dev/null` ([[internals/holding-a-deny|holding-a-deny]]).

## Rejected

- **Mounting by name:** the race above.
- **A by-name fallback on an old bwrap:** it keeps the race on exactly the hosts least likely to be updated, and is a second renderer to keep in agreement with the first.

## Consequences

- bwrap checks the descriptor against the destination after each mount, so a destination turned into a symlink after the open kills the launch rather than moving the mount.
- **The destination residual.** A destination is still a name bwrap resolves inside the new root: a writer that turns an ancestor under a writable bind into a symlink during setup can put a handle's content at another name, or make bwrap create a mountpoint on the host ([[decisions/260905_an-envelope-does-not-touch-the-host|an-envelope-does-not-touch-the-host]]). It cannot expose an inode no handle holds.
- **Judge to open.** The image is opened at the real path the guard judged, so a renamed ancestor can substitute another program only between judgment and open ([[decisions/261013_the-image-is-not-pinned|the-image-is-not-pinned]]).
- The two pinned binaries are the one open that follows symlinks, taken at boot before any grant exists ([[invariants/the-envelope-binary-is-pinned-at-boot|the-envelope-binary-is-pinned-at-boot]]).

## Where

- `Binds::open`, `Bind`, `open_nofollow` (`core/src/authority/sandbox/linux/mount_plan.rs`); `render_objects` (`core/src/path/render.rs`).
- `bwrap_argv`, `bwrap_command` (`core/src/authority/sandbox/linux.rs`); `SandboxFeatures` (`linux/host.rs`); `FdSlot` (`warrant/handoff.rs`).
- Tests: `every_bind_is_a_handle_by_slot_in_layer_order`, `a_prefix_whose_component_became_a_symlink_since_render_is_refused` (`linux/tests/render.rs`); `a_prefix_swapped_for_a_symlink_after_the_open_shows_what_was_opened` (`linux/tests/spawn.rs`).
