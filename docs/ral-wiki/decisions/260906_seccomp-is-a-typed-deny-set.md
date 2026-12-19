---
status: active
verified_at_commit: 9d8a10b1e
verified_at_date: 2026-12-19
anchors: [DENY_RULES, confinement_programs, Verdict, Programs, seccomp_programs, x32_guard_program, killed, Denials::hint]
---

# The seccomp filter is a typed deny-set

**One typed seccomp deny-set compiles to BPF and names the calls it kills for the `SIGSYS` hint.**

## Context

- A syscall filter, like the mount plan and Landlock ruleset, can be built from policy data. Without that data a diagnostic cannot tell an immutable syscall restriction from a missing grant allowance.
- A `SIGSYS` ending is enough to name what the filter kills, not enough to identify what the program attempted.

## Decision

- **A deny-set, not an allow-list.** An envelope runs whatever `exec` admits (compilers, JVMs, `podman`), and an allow-list makes every unanticipated syscall an unattributable SIGSYS ([[design/two-enforcers|two-enforcers]]). The deny-set grows, with argument conditions.
- **Independent of the projection.** The filter is keyed on nothing in the grant, so it is compiled once per process.
- **No mounting and no containers inside a grant.** The mount family is killed; user-namespace creation and `setns` answer `EPERM`, so rootless `podman`, Chrome's sandbox and a nested `bwrap` report their own error. Mount authority in the payload would undo every deny mask ([[decisions/260906_the-envelope-is-a-process-namespace|the-envelope-is-a-process-namespace]]).
- **A socket names a peer, so families whose peers no grant models are refused, independently of `net`.** Only Unix, IPv4, IPv6 and routing netlink are admitted (`NETLINK_ROUTE` is read-only for an unprivileged socket and needed by `getifaddrs` and `getaddrinfo`), so future families and their module autoloading are refused too. io_uring answers `EPERM`: its socket and connect operations bypass `socket(2)`.
- **One value, two readers.** The deny-set compiles to BPF and supplies the calls and reasons in the `SIGSYS` hint. Each killed call's reason belongs to its verdict; an errno rule's reason is a source comment, and errno verdicts produce no audit record. A const check rejects duplicate syscalls and empty alternatives. The hint names possible causes, not the syscall a particular command made.
- **Criteria.** `Kill` where no unprivileged program has a legitimate use inside a confined command and the kernel surface is historically exploitable; `Errno` where a legitimate tool may try and should be told no in its own words.
- **`seccompiler` compiles; ral stacks.** A `seccompiler` filter has one `match_action`, so the kill action and each distinct errno action compile to separate programs and are stacked; the kernel keeps the most severe result, so order is immaterial. `clone3` answers `ENOSYS`, so glibc and Rust std fall back to `clone`, whose flags the filter can read.
- **The x32 guard is ral's.** `seccompiler`'s prologue compares `seccomp_data.arch` only; x32 shares `AUDIT_ARCH_X86_64` and differs in bit 30 of `nr`, so an x32 call would match no rule and pass. A further x86-64 program closes it.

## Rejected

- **An allow-list:** right for gVisor's one fixed Sentry, wrong for an envelope that runs arbitrary programs.
- **A `socket` rule keyed on `net: false`:** `--unshare-net` already holds `net`, and a second copy of a promise is a place for two enforcers to disagree.
- **Folding `ENOSYS` into `EPERM`** to save a program: the `clone3`-to-`clone` fallback is keyed on `ENOSYS`.

## Consequences

- Refused families break: `lsusb` and libudev monitors (`NETLINK_KOBJECT_UEVENT`), the kernel backends of cryptsetup and OpenSSL's afalg engine (`AF_ALG`); `sudo` and PAM tools warn (`NETLINK_AUDIT`); `ss` falls back to `/proc/net` (`NETLINK_SOCK_DIAG`).
- io_uring runtimes fail at startup, as on a host with `kernel.io_uring_disabled=2`.
- `chroot` is not denied: harmless without mount.

## Where

- `DENY_RULES`, `Verdict`, `confinement_programs` and `x32_guard_program`: `core/src/authority/sandbox/linux/seccomp.rs`; the compiled `Programs` they build, and the jail installs, are `core/src/process/seccomp.rs`.
- Read by launch through `seccomp_programs` (`core/src/authority/sandbox/linux.rs`) and by `Denials::hint` (`core/src/authority/sandbox/diag.rs`) through `killed` (`core/src/authority/sandbox/linux/seccomp.rs`).
- See also [[decisions/260906_landlock-exec-layer|landlock-exec-layer]], `docs/SPEC.md` §12.11.
