# The kernel admits no program the guard refuses

**A grant's OS exec projection never admits a program the in-process guard refuses; only the support a launch needs may widen the kernel's set.**

## Why

The guard judges a head before the spawn; the kernel also judges what the child execs on its own. Both enforce `exec ∧ read`: in a guest no mount holds reads, so the read half joins the executable table. The rules omit what the kernel cannot express, including a bundled tool's name and a Landlock name veto beneath a directory the payload can write. Support yields to every exclusion ([[invariants/support-yields-to-every-exclusion|support-yields-to-every-exclusion]]); other differences, including the Linux host launcher pins under unrestricted exec, are [[design/sandbox-limits|declared limits]].

## Where

- `ExecRules::for_kernel` and `KernelRules::with_support` (`core/src/authority/policy/exec.rs`); `SandboxProjection::of` joins live support and `ExecProjection::meet_read` combines the guest's two halves (`core/src/authority/sandbox/projection.rs`).
- Pinned by `exec_projection_never_out_permits_the_guard`, a differential over adversarial two-layer stacks, and `sandbox_projection_does_not_leak_outer_raw_prefix` (`core/tests/integration/api/grants.rs`); on macOS by `mac_profile_runs_nothing_the_fs_does_not_read` and `mac_profile_admits_ral_only_where_the_policy_names_it` (`core/src/authority/sandbox/macos.rs`); for guests by `a_guest_launch_refuses_what_its_exec_or_its_fs_excludes` (`core/src/authority/sandbox/linux/tests/exec.rs`).

## See also

[[design/two-enforcers|two-enforcers]], [[internals/exec-judgment|exec-judgment]].
