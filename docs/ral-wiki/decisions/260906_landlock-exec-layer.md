---
status: active
amended_by: [decisions/261027_unix-sockets-follow-writes]
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [plan, build, Landlocked::enter, ParcelRole::Ruleset, Rights::REFER, Scoped::ENVELOPE, expand, vetoes_walk, lowered, admit_sockets]
---

# Kernel exec confinement on Linux is a Landlock layer inside the envelope

**A confined payload enters a Landlock domain of its own, inside bwrap, rendering `ExecProjection::Restricted`, so a descendant's `sh -c` or `find -exec` is gated by the kernel and not only by ral's dispatch.**

## Context

- The Linux envelope was a mount namespace and a seccomp blocklist, neither path-aware. Path-scoped exec confinement held only at ral's own dispatch ([[design/grant|grant]]); a descendant was not held to per-path exec rules by the kernel, as it is under Seatbelt.

## Decision

- **The payload enters the layer inside bwrap.** A Landlock domain that handles any filesystem right forbids `mount(2)`, bwrap's first act, so the order is bwrap, then the payload's own `restrict_self`.
- **The parent builds the ruleset and lends it.** It creates the ruleset by raw syscalls, opens every admit in the host without following symlinks, and lends the descriptor in the warrant as `ParcelRole::Ruleset`. The payload probes nothing; the one rule it adds is `Refer` on `/`, because the envelope's root exists only inside.
- **The floor fails closed.** An exec-restricting grant is refused on a kernel without Landlock; a payload promised a ruleset that never arrived refuses to run; a probe failing with an unexpected errno refuses the launch. Only an unrestricted exec projection on a kernel without Landlock launches with nothing to enter. Floors are probed by syscall, never read off `uname`.

Four facts about Landlock shape the layer:

1. **It is allow-list only.** The filesystem half stays with bwrap's mounts. On the exec half a deny outside every admit is already absence; a deny inside an admit is rendered by subtraction: a directory with nothing blocked beneath it is one rule, one holding a deny or a walked veto is listed entry by entry, each judged by the exec table, so a deny under another spelling holds ([[decisions/261006_denies-hold-under-every-spelling|denies-hold-under-every-spelling]]). The listing is a snapshot: a program added afterwards is denied until the next launch, the fail-closed side of a declared asymmetry with Seatbelt. A name veto is walked only where no write reaches, since under a write the child can author a renamed copy. What stays with ral's gate: those vetoes, later additions, and anything under a directory the walk cannot read, which is admitted nowhere.
2. **A domain restricts only what it handles, except `Refer`.** Any domain refuses every cross-directory rename and link with `EXDEV` unless it handles and grants `Refer`, which ABI 1 cannot. From ABI 2 a layer handling any fs right also handles `Refer` and grants it on `/`; granting it on each mounted handle instead would leave `/tmp`, `/dev/shm` and the cwd stand-in, tmpfs the parent never sees, under `EXDEV`. A rename that would gain file rights still gets `EXDEV`.
3. **`execve` needs `Execute` on the binary and its `PT_INTERP` only**, and for a `#!` script on its interpreter, admitted as a carrier ([[decisions/261004_exec-carriers|exec-carriers]]); mapped libraries need nothing. So the platform base is the loader files, never a command directory. **The layer gates which paths may be `execve`d, never which code runs**: a loader handed an unadmitted binary, an interpreter handed a script, and `mmap(PROT_EXEC)` run code it never sees.
4. **The scopes are an envelope invariant, not a projection.** From ABI 6, `LANDLOCK_SCOPE_SIGNAL` and `LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET` apply on every launch: a confined child signalling a host process gets `EPERM`, closing the same-uid `kill` hole where no pid namespace can be built, and a child sharing the host's network namespace reaches no abstract socket bound outside. From ABI 9 the handled set also holds pathname-socket resolution ([[decisions/261027_unix-sockets-follow-writes|unix-sockets-follow-writes]]).

## Rejected

- **A path-aware seccomp filter:** seccomp sees a pointer, not the path it names.
- **An fs layer handling `ReadFile`:** `execve` would need `ReadFile` on the binary and the loader on the whole library closure, a far larger rule set than exec alone.
- **The layer before the envelope:** it forbids `mount(2)` and kills bwrap.
- **The `landlock` crate:** it can neither hand a ruleset over nor adopt one.

## Where

- `core/src/authority/sandbox/linux/landlock.rs`: `plan` decides handled rights and scopes from the exec projection and probed ABI; `build` creates the ruleset, admits exec (`expand`, `vetoes_walk`, `lowered`) and sockets (`admit_sockets`), and lends it; `Landlocked::enter` runs in the payload.
- The lend: `Handoff::lend` with `ParcelRole::Ruleset` (`core/src/authority/sandbox/warrant/handoff.rs`).
- Pinned by `a_cross_directory_rename_inside_the_write_prefix_still_works` and the other spawning tests in `core/src/authority/sandbox/linux/tests/exec.rs`.
- See also [[internals/linux-envelope|linux-envelope]], [[design/two-enforcers|two-enforcers]].
