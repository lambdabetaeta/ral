---
generated_at_commit: f0e2b8448f11e1d09726cbd095ca15c2ebf6501c
generated_at_date: 2026-12-26
covers_paths: [core/src/authority/sandbox/, core/src/authority/sandbox.rs]
---

# Map: core / sandbox

**`authority/sandbox/` projects a grant onto each platform's OS sandbox — bwrap and Landlock on Linux hosts, Landlock under the guest jail, Seatbelt on macOS, AppContainer on Windows — and holds the warrant trampoline; this page points at its files.** The in-process half is [[map/core/authority|authority]]; why both exist is [[design/two-enforcers|two-enforcers]].

## Common

- `sandbox.rs` — module root: `pin` and `boot` (startup pinning, and on Windows the orphan sweep), `teardown_session`, `EXEC_ENFORCED` (each backend's `RENDERS_EXEC`), `WITHHOLDS_GPU`, `protected_images`, `InstallToken` (the sandbox side's proof for `Installing` handles).
- `projection.rs` — `SandboxProjection::of` folds a stack into `FsProjection` and `ExecProjection` (`meet_read` for guest exec). `FsLists` holds read, write and deny lists; `FsProjection::rendered` returns `RenderedFs`, with Unix `pinned_dirs` derived from `exclusion_positions` and write prefixes. Support joins as allowances ([[invariants/support-yields-to-every-exclusion|support-yields-to-every-exclusion]]).
- `carriers.rs` — `carriers`, `linkers`, `trusted_real`, `system_only`: the live support a script or dynamic program needs to start ([[decisions/261004_exec-carriers|exec-carriers]]).
- `launch.rs` — the per-command launcher: `Confinement` (`Unconfined`, `Projected`, `Guest`), `ProgramImage` (`File`, `Tool`), `ProgramLaunch` (`Direct`, `Wrapped`, and on Windows `Contained`, whose spawn mints the AppContainer token), `sandboxed_command`, `guest_trampolined`, `interpreter_of`, `kernel_floor`; `apply_guest_jail`, which lowers the grant's `Net` to the jail's `Network` and fetches the compiled deny-set ([[internals/the-guest|the-guest]]).
- `reexec.rs` — `Pinned`, `OWN`, `pin_self`, `own_binary`: executables pinned at boot and exec'd by descriptor ([[invariants/the-envelope-binary-is-pinned-at-boot|the-envelope-binary-is-pinned-at-boot]]).
- `diag.rs` — `Denials`, `interpreter_hint`: hints on failures of confined commands.
- `diag/macos.rs` — `Denials::hint`, `log_show`, `collect_output`: the Seatbelt report.
- `carve.rs` — `carve`: subtracts exclusions from allowances for a backend that cannot (Windows).

## Warrant and trampoline

- `warrant.rs` — `Warrant` (the confinement to enter and the `ProgramImage` to run), `Confined`, and the per-platform `KernelPolicy` it carries; it crosses as its `Datum`.
- `warrant/handoff.rs` — `FdPlan`, `FdSlot`, `Slots`, `parcel`: fixed descriptor slots, inherited files and descriptor sweep.
- `warrant/trampoline.rs` — `serve_warrant` and `SetupStatus::{Ready, Failed, Silent}`: `ral --warrant <w> <r>`; enters the confinement, runs the image and reports its ending ([[decisions/261107_the-trampoline-is-a-supervisor|the-trampoline-is-a-supervisor]], [[invariants/a-supervisor-never-execs|a-supervisor-never-execs]], [[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]]). Flow: [[internals/confined-launch|confined-launch]].

## Linux — [[internals/linux-envelope|linux-envelope]]

- `linux.rs` — `pin_bwrap`, `bwrap_for`, `bwraps`, `Wrapper`, `bwrap_command`, `bwrap_argv`: the launch wrapper and its bwrap options.
- `linux/mount_plan.rs` — `MountPlan`, `Bind`, `Binds`, `Layer`, `Deny`: the mount plan. `DenyMask` is one of `EmptyDir`, `UnopenableNode`, `OnItsTarget`, `LeftAbsent`.
- `linux/landlock.rs` — `plan`, `build`, `View`, `Landlocked`, `Walk::clean`, `Walk::whole`, `admit_sockets`, `BASELINE_ABI`, `RENDERS_EXEC`: the exec, scope and socket ruleset ([[decisions/260906_landlock-exec-layer|landlock-exec-layer]]).
- `linux/seccomp.rs` — `DENY_RULES`, `confinement_programs`, `killed`: the typed syscall deny-set ([[decisions/260906_seccomp-is-a-typed-deny-set|seccomp-is-a-typed-deny-set]]).
- `linux/host.rs` — `SandboxFeatures`, what each pinned bwrap builds here, kept once it has answered (`SandboxFeatures::of`); `linux/gpu.rs` — `GpuNodes`.

## macOS — [[internals/seatbelt-profile|seatbelt-profile]]

- `macos.rs` — `Profile`, `build_profile`, `apply_profile`, `withheld_service`, `RENDERS_EXEC`.
- `macos-base.sbpl`, `macos-net.sbpl`, `macos-gpu.sbpl` — the policy-independent base and the net and gpu clauses the rendered rules are laid over.

## Windows — [[internals/windows-appcontainer|windows-appcontainer]]

- `windows.rs` — module root.
- `windows/appcontainer.rs` — `AppContainerProfile`, `OwnedContainerSid`, `OwnedCapabilitySid`, `CapabilitySids`, `SecurityCapabilitiesAttr` (the `ContainerToken` a spawn carries), `registered_profiles`: profile lifecycle and `LowBox` capabilities.
- `windows/dacl/` — `fs_capability_name`, `ensure_frozen_grant` (`mod.rs`); `stamp.rs`, `mutex.rs`, `acl.rs`, `frozen.rs`; `deny.rs` — `ensure_unreachable` ([[decisions/260730_path-derived-capability-sids|path-derived-capability-sids]]).
- `windows/session.rs` — `SessionSandbox`, `confine`, `boot_recover`, `teardown`; `windows/local.rs` — Win32 local allocations.

## Tests and limits

In-crate tests sit beside each module; live-sandbox assurance is `core/tests/integration/assurance/{fs,ipc,landlock,loader_env,survivors,warrants}.rs`, run through `test_helper::confinement`. Process budgets are `process/limits` ([[map/core/process|process]]). Declared limits: [[design/sandbox-limits|sandbox-limits]].
