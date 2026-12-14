# The kernel admits no program the guard refuses

**A grant's OS exec projection never admits a program the in-process guard refuses; only the support a launch needs may widen the kernel's set.**

## Why

The guard judges a head before the spawn; the kernel judges what the child execs on its own (`sh -c`, `find -exec`). If the kernel's table admitted more, a child would run what ral refuses. The kernel's rules are the guard's own table less what it cannot express (a bundled tool's name, a veto beneath a writable directory), so it may be narrower, never wider; support yields to every exclusion ([[invariants/support-yields-to-every-exclusion|support-yields-to-every-exclusion]]). The one declared exception is the Linux launcher pins under an unrestricted exec ([[design/sandbox-limits|sandbox-limits]]).

## Where

- `ExecRules::for_kernel` and `KernelRules::with_support` (`core/src/authority/policy/exec.rs`); `SandboxProjection::of` joins the live support (`core/src/authority/sandbox/projection.rs`).
- Pinned by `exec_projection_never_out_permits_the_guard`, a differential over adversarial two-layer stacks, and `sandbox_projection_does_not_leak_outer_raw_prefix` (`core/tests/integration/api/grants.rs`); on macOS by `mac_profile_runs_nothing_the_fs_does_not_read` and `mac_profile_admits_ral_only_where_the_policy_names_it` (`core/src/authority/sandbox/macos.rs`).

## See also

[[design/two-enforcers|two-enforcers]], [[internals/exec-judgment|exec-judgment]].
