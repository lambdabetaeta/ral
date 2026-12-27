---
status: active
amended_by: [decisions/261027_unix-sockets-follow-writes]
verified_at_commit: bb71ca623
verified_at_date: 2026-12-19
anchors: [plan, build, guest_trampolined, ExecProjection::meet_read, View, WrappedLaunch::jailed, enter_layer, mutable_by, Walk::clean, Walk::whole, Excluded::positions, Rights::REFER]
---

# Kernel exec confinement on Linux is a Landlock layer inside the envelope

**On a Linux host the trampoline enters the Landlock layer inside bwrap; in a guest it enters the layer below the jail, which scopes every command.**

## Context

- The Linux envelope was a mount namespace and a seccomp blocklist, neither path-aware. Path-scoped exec confinement held only at ral's own dispatch ([[design/grant|grant]]); a descendant was not held to per-path exec rules by the kernel, as it is under Seatbelt.

## Decision

- **Entry follows the outer confinement.** A layer handling a filesystem right forbids mounts, so on a host bwrap mounts first. In a guest the jail scopes signals and abstract Unix sockets for every command. For a script's command it handles only the cross-directory reference right and grants it on `/`; an install's also bounds writes ([[decisions/261224_a-guest-install-is-the-engines|a-guest-install-is-the-engines]]). With a projection, it leaves the inherited descriptors to the trampoline, which enters the projected layer, sweeps the descriptors and supervises in a fresh process group.
- **The guest table is `exec ∧ read` (law 7).** No per-grant mount holds the read region, so the same table decides both halves of executable admission. The trampoline enters a layer only for restricted exec or pathname socket resolution (from ABI 9). It adds no scope and handles no read or write right. The veto walk judges writability for the guest payload's uid. Pathname sockets follow the typed write prefixes and exclusions, without rendering ([[invariants/a-unix-socket-is-reached-where-one-may-write|a-unix-socket-is-reached-where-one-may-write]]).
- **The parent builds the ruleset and lends it.** It opens admissions without following symlinks and lends the descriptor in the warrant. The trampoline probes nothing and adds only the cross-directory reference rule on `/` when needed, since a host envelope's root exists only inside.
- **The floor fails closed.** The guest refuses to boot below ABI 6. On a host without Landlock an exec restriction that needs kernel rules is refused. An unexpected probe error or a promised but missing ruleset refuses launch. Floors are probed by syscall.

Four facts about Landlock shape the layer:

1. **It is allow-list only.** A deny outside every admission is already absence. Inside an admission the table subtracts it by listing entries along the excluded spine, judging each under every spelling ([[decisions/261006_denies-hold-under-every-spelling|denies-hold-under-every-spelling]]). A listing is a snapshot: a program added there waits for the next launch. A name veto walks only where the payload cannot write now or after its own `chmod`, and never beneath a table that admits every program. Where a veto walks, one rule admits a directory whole only after a complete read of the relevant subtree finds no vetoed file. The proof is memoized per inode, as rules are. An I/O error probing writability never proves a directory admissible whole.
2. **Cross-directory references must be granted in every layer.** When layers stack, a scoped layer can deny cross-directory rename and hard link even if it handles no filesystem rights. A grant in one layer cannot lift a refusal in another. From ABI 2 every entered layer handles `REFER` and grants it on its own `/`; granting only on the mounted handles would miss private mounts the parent cannot see. ABI 1 cannot grant this right. A rename that would gain file rights still gets `EXDEV`.
3. **`execve` needs `Execute` on the binary and its `PT_INTERP` only**, and for a `#!` script on its interpreter, admitted as a carrier ([[decisions/261004_exec-carriers|exec-carriers]]); mapped libraries need nothing. So the platform base is the loader files, never a command directory. **The layer gates which paths may be `execve`d, never which code runs**: a loader handed an unadmitted binary, an interpreter handed a script, and `mmap(PROT_EXEC)` run code it never sees.
4. **The scopes are an envelope invariant, not a projection.** From ABI 6 every wrapped host launch scopes signals and abstract Unix sockets, even without a private pid or network namespace. The guest jail enters the same scopes for every command, projected or not. Pathname socket resolution is a separate right ([[decisions/261027_unix-sockets-follow-writes|unix-sockets-follow-writes]]).

## Rejected

- **A path-aware seccomp filter:** seccomp sees a pointer, not the path it names.
- **Read or write rights in the guest layer:** read rights would require admission of the binary, loader and library closure; write rights cannot deny creation of just one absent name, and the programs' required writes are not yet established.
- **The projected layer before bwrap or in the guest's pre-exec hook:** it prevents bwrap's mounts or gates the trampoline's own exec, which would require admitting ral as a program.
- **bwrap in a guest:** it needs user namespaces and a second mount namespace, which would break the guest's use of unmount to certify folder withdrawal.
- **Forwarding signals from the supervisor:** it cannot distinguish pid-directed signals from group-directed ones and would deliver a group signal twice.
- **Reordering hooks or exempting selected descriptor slots:** the jail marks descriptors only for the program it execs; the launcher instead sweeps for its own child.
- **Scoping only projected commands:** whether signalling a process works would depend on whether a grant projects.
- **Proofs keyed by position:** an inode cannot be admitted whole at one position and entry by entry at another.
- **The `landlock` crate:** it can neither hand a ruleset over nor adopt one.

## Consequences

- The guest ceiling's executable admission binds every descendant, within the declared [[design/sandbox-limits|sandbox limits]].
- No guest command can signal a process or reach an abstract Unix socket outside its domain.
- Each projected guest command has one supervisor. The guest kernel builds in Landlock and must provide ABI 6 or later.

## Where

- `core/src/authority/sandbox/linux/landlock.rs`: `plan`, `build`, `View`, `admit_sockets`, `Walk::clean`, `Walk::whole`, `Landlocked::enter`. `mutable_by` reads the held descriptor (`core/src/path/handle/linux.rs`). The shared `Ruleset`, `Rights::REFER` and `Scoped::ABSTRACT_UNIX_AND_SIGNAL` are in `core/src/process/landlock.rs`.
- `Confinement::Guest`, `guest_trampolined` (`core/src/authority/sandbox/launch.rs`), `ExecProjection::meet_read` (`core/src/authority/sandbox/projection.rs`) and `WrappedLaunch::jailed` (`core/src/process/launch/wrapper.rs`).
- `execs_program` and `enter_layer` (`core/src/process/jail/linux.rs`); `enter_layer` grants the jail's reference right before entering its ruleset. `landlock_scopes` (`ral-guest/src/sysctl.rs`) checks ABI 6 at boot.
- The lend: `FdPlan::lend` with `ParcelRole::Ruleset` (`core/src/authority/sandbox/warrant/handoff.rs`).
- Rename coverage: `a_layer_handles_what_its_view_and_its_kernel_need` (`core/src/authority/sandbox/linux/landlock/tests.rs`), `a_cross_directory_rename_inside_the_write_prefix_still_works` (`core/src/authority/sandbox/linux/tests/exec.rs`), `the_scope_allows_renaming_between_sibling_directories` with and without a second filesystem layer (`core/src/process/jail/linux.rs`), and the Office case “guest-local rename across sibling directories” (`synod/examples/guest-acceptance.rs`).
- See also [[internals/linux-envelope|linux-envelope]], [[design/two-enforcers|two-enforcers]].
